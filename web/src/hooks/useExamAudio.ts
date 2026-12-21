import { useCallback, useEffect, useRef, useState } from 'react'

/**
 * About -80 dBFS: inaudible, but not digital silence. Browsers and audio drivers put an idle
 * output to sleep after a stretch of exact zeros and lose the first samples when it wakes up,
 * which cut off the first words of each reply (#53).
 */
const KEEP_ALIVE_LEVEL = 0.0001
/** Grace period before flagging a still-suspended AudioContext as blocked, avoiding flicker when allowed resume() trails decode. */
const AUTOPLAY_BLOCK_DELAY_MS = 150

interface Playback {
  context: AudioContext
  analyser: AnalyserNode
  /** Feeds the destination a constant near-zero signal so the output never goes idle. */
  keepAlive: ConstantSourceNode | null
  samples: Uint8Array<ArrayBuffer>
  sources: Set<AudioBufferSourceNode>
  queue: Promise<void>
  nextStart: number
  /** Bumped by stopAudio so clips still decoding are dropped. */
  generation: number
  disposed: boolean
  onStateChange: () => void
  blockTimer: ReturnType<typeof setTimeout> | null
}

function clearBlockTimer(playback: Playback) {
  if (playback.blockTimer !== null) {
    clearTimeout(playback.blockTimer)
    playback.blockTimer = null
  }
}

/** Standard 'suspended' plus Safari/WebKit's 'interrupted' state both wait on resume(). */
function isBlockedState(state: string): boolean {
  return state === 'suspended' || state === 'interrupted'
}

export function useExamAudio() {
  const playbackRef = useRef<Playback | null>(null)
  const [audioBlocked, setAudioBlocked] = useState(false)

  const clearBlocked = useCallback((playback: Playback) => {
    clearBlockTimer(playback)
    if (!playback.disposed) setAudioBlocked(false)
  }, [])

  const scheduleBlockedCheck = useCallback((playback: Playback, generation: number) => {
    if (
      playback.disposed ||
      playback.generation !== generation ||
      playback.blockTimer !== null ||
      !isBlockedState(playback.context.state)
    ) return
    playback.blockTimer = setTimeout(() => {
      playback.blockTimer = null
      if (!playback.disposed && playback.generation === generation && isBlockedState(playback.context.state)) {
        setAudioBlocked(true)
      }
    }, AUTOPLAY_BLOCK_DELAY_MS)
  }, [])

  /** Resume a browser-suspended AudioContext from a user gesture and clear the warning once unblocked. */
  const unlockAudio = useCallback(() => {
    const playback = playbackRef.current
    if (!playback || playback.disposed) return
    const { context } = playback
    if (!isBlockedState(context.state)) {
      clearBlocked(playback)
      return
    }
    void context.resume()
      .then(() => {
        if (!playback.disposed && !isBlockedState(context.state)) {
          clearBlocked(playback)
        }
      })
      .catch((error) => console.warn('Could not resume exam audio:', error))
  }, [clearBlocked])

  /** ``onStart`` runs when this clip's sound begins, not when it is queued. */
  const playAudio = useCallback((base64: string, onDone?: () => void, onStart?: () => void) => {
    let doneCalled = false
    const notifyDone = () => {
      if (!doneCalled) {
        doneCalled = true
        onDone?.()
      }
    }
    if (!playbackRef.current) {
      try {
        const context = new AudioContext()
        const analyser = context.createAnalyser()
        analyser.fftSize = 256
        analyser.connect(context.destination)
        const onStateChange = () => {
          const current = playbackRef.current
          if (!current || current.disposed || current.context !== context) return
          if (!isBlockedState(context.state)) clearBlocked(current)
        }
        if (typeof context.addEventListener === 'function') {
          context.addEventListener('statechange', onStateChange)
        }
        playbackRef.current = {
          context, analyser, keepAlive: startKeepAlive(context), samples: new Uint8Array(analyser.fftSize),
          sources: new Set(), queue: Promise.resolve(), nextStart: 0, generation: 0, disposed: false,
          onStateChange, blockTimer: null,
        }
      } catch (err) {
        console.error('Failed to create AudioContext:', err)
        notifyDone()
        return
      }
    }
    const playback = playbackRef.current
    const { context, analyser } = playback
    const generation = playback.generation
    // A browser may require a user gesture before sound can begin.
    if (isBlockedState(context.state)) {
      void context.resume()
        .then(() => {
          if (!playback.disposed && !isBlockedState(context.state)) {
            clearBlocked(playback)
          }
        })
        .catch((error) => {
          console.warn('Audio needs a user gesture:', error)
          if (!playback.disposed && playback.generation === generation && isBlockedState(context.state)) {
            clearBlockTimer(playback)
            setAudioBlocked(true)
          }
        })
    }
    playback.queue = playback.queue.then(async () => {
      if (playback.disposed || playback.generation !== generation) {
        notifyDone()
        return
      }
      const bytes = Uint8Array.from(atob(base64), (char) => char.charCodeAt(0))
      const buffer = await context.decodeAudioData(bytes.buffer)
      if (playback.disposed || playback.generation !== generation) {
        notifyDone()
        return
      }
      if (isBlockedState(context.state)) {
        scheduleBlockedCheck(playback, generation)
      } else {
        clearBlocked(playback)
      }
      const source = context.createBufferSource()
      source.buffer = buffer
      source.connect(analyser)
      playback.sources.add(source)
      source.onended = () => {
        source.disconnect()
        playback.sources.delete(source)
        notifyDone()
      }
      const start = Math.max(context.currentTime, playback.nextStart)
      source.start(start)
      playback.nextStart = start + buffer.duration
      if (onStart) {
        const delayMs = (start - context.currentTime) * 1000
        if (delayMs > 20) {
          setTimeout(() => {
            if (!playback.disposed && playback.generation === generation) onStart()
          }, delayMs)
        } else {
          onStart()
        }
      }
    }).catch((error) => {
      if (!playback.disposed) console.error('Failed to play exam audio:', error)
      notifyDone()
    })
  }, [clearBlocked, scheduleBlockedCheck])

  /** Silence everything now; each stopped or pending clip still reports done once. */
  const stopAudio = useCallback(() => {
    const playback = playbackRef.current
    if (!playback || playback.disposed) return
    playback.generation += 1
    clearBlocked(playback)
    for (const source of [...playback.sources]) {
      const ended = source.onended
      source.onended = null
      try {
        source.stop()
      } catch (error) {
        console.warn('Could not stop audio clip:', error)
      }
      // Runs the clip's own cleanup and its onDone callback.
      ended?.call(source, new Event('ended'))
    }
    playback.nextStart = 0
  }, [clearBlocked])

  const getOutputVolume = useCallback(() => {
    const playback = playbackRef.current
    if (!playback || playback.disposed || playback.context.state !== 'running') return 0
    playback.analyser.getByteTimeDomainData(playback.samples)
    let sum = 0
    for (const sample of playback.samples) sum += (sample / 128 - 1) ** 2
    return Math.min(1, Math.sqrt(sum / playback.samples.length) * 2)
  }, [])

  useEffect(() => {
    window.addEventListener('pointerdown', unlockAudio)
    window.addEventListener('pointerup', unlockAudio)
    window.addEventListener('keydown', unlockAudio)
    return () => {
      window.removeEventListener('pointerdown', unlockAudio)
      window.removeEventListener('pointerup', unlockAudio)
      window.removeEventListener('keydown', unlockAudio)
      const playback = playbackRef.current
      playbackRef.current = null
      if (!playback) return
      playback.disposed = true
      clearBlockTimer(playback)
      if (typeof playback.context.removeEventListener === 'function') {
        playback.context.removeEventListener('statechange', playback.onStateChange)
      }
      for (const source of playback.sources) {
        source.onended = null
        source.stop()
        source.disconnect()
      }
      playback.sources.clear()
      if (playback.keepAlive) {
        playback.keepAlive.stop()
        playback.keepAlive.disconnect()
      }
      playback.analyser.disconnect()
      void playback.context.close().catch((error) => console.warn('Could not close exam audio:', error))
    }
  }, [unlockAudio])

  return { playAudio, stopAudio, getOutputVolume, audioBlocked, unlockAudio }
}

/** Bypasses the analyser so the visualizer still reads true silence between clips. */
function startKeepAlive(context: AudioContext): ConstantSourceNode | null {
  try {
    const source = context.createConstantSource()
    source.offset.value = KEEP_ALIVE_LEVEL
    source.connect(context.destination)
    source.start()
    return source
  } catch (error) {
    console.warn('Could not keep the audio output awake:', error)
    return null
  }
}
