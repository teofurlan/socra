import { renderHook, act } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { FakeAudioContext } from '@/test/fakeSocket'
import { useExamAudio } from './useExamAudio'

const CLIP = btoa('RIFF')

async function flush() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
}

describe('useExamAudio keep-alive', () => {
  beforeEach(() => {
    FakeAudioContext.instances = []
    vi.stubGlobal('AudioContext', FakeAudioContext)
  })
  afterEach(() => vi.unstubAllGlobals())

  it('keeps the output fed with an inaudible signal so the first words are not lost', async () => {
    const { result } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    await flush()

    const context = FakeAudioContext.latest()
    expect(context.constantSources).toHaveLength(1)
    const keepAlive = context.constantSources[0]
    expect(keepAlive.offset.value).toBeGreaterThan(0)
    expect(keepAlive.offset.value).toBeLessThanOrEqual(0.001)
    expect(keepAlive.connect).toHaveBeenCalledWith(context.destination)
    expect(keepAlive.connect).not.toHaveBeenCalledWith(context.analyser)
    expect(keepAlive.start).toHaveBeenCalledTimes(1)
  })

  it('starts one keep-alive per context, not one per clip, and still plays every clip', async () => {
    const { result } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    act(() => result.current.playAudio(CLIP))
    await flush()
    await flush()

    const context = FakeAudioContext.latest()
    expect(context.constantSources).toHaveLength(1)
    expect(context.sources).toHaveLength(2)
    expect(context.sources[0].start).toHaveBeenCalledWith(2)
    expect(context.sources[1].start).toHaveBeenCalledWith(2.25)
  })

  it('stopAudio silences clips but keeps the output awake', async () => {
    const { result } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    await flush()
    act(() => result.current.stopAudio())

    const context = FakeAudioContext.latest()
    expect(context.sources[0].stop).toHaveBeenCalled()
    expect(context.constantSources[0].stop).not.toHaveBeenCalled()
  })

  it('stops the keep-alive when the hook unmounts', async () => {
    const { result, unmount } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    await flush()
    unmount()

    const context = FakeAudioContext.latest()
    expect(context.constantSources[0].stop).toHaveBeenCalled()
    expect(context.constantSources[0].disconnect).toHaveBeenCalled()
    expect(context.close).toHaveBeenCalled()
  })
})

describe('useExamAudio autoplay block detection', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    FakeAudioContext.instances = []
  })
  afterEach(() => {
    vi.useRealTimers()
    vi.unstubAllGlobals()
  })

  it('reports audioBlocked when AudioContext stays suspended past the grace period and clears it on unlockAudio', async () => {
    class BlockedAudioContext extends FakeAudioContext {
      state = 'suspended'
      override resume = vi.fn(() => new Promise<void>(() => {}))
    }
    vi.stubGlobal('AudioContext', BlockedAudioContext)

    const { result } = renderHook(() => useExamAudio())
    expect(result.current.audioBlocked).toBe(false)

    act(() => result.current.playAudio(CLIP))
    await flush()
    expect(result.current.audioBlocked).toBe(false)

    act(() => vi.advanceTimersByTime(150))
    expect(result.current.audioBlocked).toBe(true)

    const context = FakeAudioContext.latest()
    context.resume.mockImplementation(async () => {
      context.setState('running')
    })

    act(() => result.current.unlockAudio())
    await flush()

    expect(result.current.audioBlocked).toBe(false)
    expect(context.resume).toHaveBeenCalledTimes(2)
  })

  it('reports audioBlocked immediately when resume rejects and clears it on pointerdown or keydown', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    class RejectingAudioContext extends FakeAudioContext {
      state = 'suspended'
      override resume = vi.fn(async () => {
        throw new Error('NotAllowedError')
      })
    }
    vi.stubGlobal('AudioContext', RejectingAudioContext)

    const { result } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    await flush()

    expect(result.current.audioBlocked).toBe(true)

    const context = FakeAudioContext.latest()
    context.resume.mockImplementation(async () => {
      context.setState('running')
    })

    act(() => {
      window.dispatchEvent(new Event('pointerdown'))
    })
    await flush()
    expect(result.current.audioBlocked).toBe(false)

    // Verify keydown also unlocks a suspended context.
    context.setState('suspended')
    context.resume.mockImplementationOnce(async () => {
      throw new Error('NotAllowedError')
    })
    act(() => result.current.playAudio(CLIP))
    await flush()
    expect(result.current.audioBlocked).toBe(true)

    context.resume.mockImplementationOnce(async () => {
      context.setState('running')
    })
    act(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter' }))
    })
    await flush()
    expect(result.current.audioBlocked).toBe(false)
    warnSpy.mockRestore()
  })

  it('never flickers audioBlocked when an allowed async resume finishes after decode within the grace window', async () => {
    class SlowAutoResumingAudioContext extends FakeAudioContext {
      state = 'suspended'
      override resume = vi.fn(() => new Promise<void>((resolve) => {
        setTimeout(() => {
          this.setState('running')
          resolve()
        }, 50)
      }))
    }
    vi.stubGlobal('AudioContext', SlowAutoResumingAudioContext)

    const observed: boolean[] = []
    const { result } = renderHook(() => {
      const audio = useExamAudio()
      observed.push(audio.audioBlocked)
      return audio
    })
    act(() => result.current.playAudio(CLIP))
    await flush()

    act(() => vi.advanceTimersByTime(50))
    await flush()
    act(() => vi.advanceTimersByTime(200))

    expect(observed).not.toContain(true)
    expect(result.current.audioBlocked).toBe(false)
  })

  it('clears audioBlocked on statechange and removes all window and context listeners on unmount', async () => {
    const removeWindowSpy = vi.spyOn(window, 'removeEventListener')
    class BlockedAudioContext extends FakeAudioContext {
      state = 'suspended'
      override resume = vi.fn(() => new Promise<void>(() => {}))
    }
    vi.stubGlobal('AudioContext', BlockedAudioContext)

    const { result, unmount } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    await flush()
    act(() => vi.advanceTimersByTime(150))
    expect(result.current.audioBlocked).toBe(true)

    const context = FakeAudioContext.latest()
    act(() => context.setState('running'))
    expect(result.current.audioBlocked).toBe(false)

    unmount()
    expect(context.removeEventListener).toHaveBeenCalledWith('statechange', expect.any(Function))
    expect(removeWindowSpy).toHaveBeenCalledWith('pointerdown', expect.any(Function))
    expect(removeWindowSpy).toHaveBeenCalledWith('pointerup', expect.any(Function))
    expect(removeWindowSpy).toHaveBeenCalledWith('keydown', expect.any(Function))
    removeWindowSpy.mockRestore()
  })

  it('cancels a pending block timer and clears audioBlocked when stopAudio runs', async () => {
    class BlockedAudioContext extends FakeAudioContext {
      state = 'suspended'
      override resume = vi.fn(() => new Promise<void>(() => {}))
    }
    vi.stubGlobal('AudioContext', BlockedAudioContext)

    const { result } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    await flush()

    // Stopping during the 150ms grace period cancels the pending timer.
    act(() => result.current.stopAudio())
    act(() => vi.advanceTimersByTime(200))
    expect(result.current.audioBlocked).toBe(false)

    // Stopping after audioBlocked is already true clears the stale banner.
    act(() => result.current.playAudio(CLIP))
    await flush()
    act(() => vi.advanceTimersByTime(150))
    expect(result.current.audioBlocked).toBe(true)

    act(() => result.current.stopAudio())
    expect(result.current.audioBlocked).toBe(false)
  })

  it('ignores a rejected resume from a clip that stopAudio already cancelled', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    let rejectResume!: (err: Error) => void
    class DeferredRejectAudioContext extends FakeAudioContext {
      state = 'suspended'
      override resume = vi.fn(() => new Promise<void>((_resolve, reject) => {
        rejectResume = reject
      }))
    }
    vi.stubGlobal('AudioContext', DeferredRejectAudioContext)

    const { result } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    act(() => result.current.stopAudio())

    rejectResume(new Error('NotAllowedError'))
    await flush()

    expect(result.current.audioBlocked).toBe(false)
    warnSpy.mockRestore()
  })

  it('unlocks suspended audio on pointerup for touch and pen user activation', async () => {
    class BlockedAudioContext extends FakeAudioContext {
      state = 'suspended'
      override resume = vi.fn(() => new Promise<void>(() => {}))
    }
    vi.stubGlobal('AudioContext', BlockedAudioContext)

    const { result } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    await flush()
    act(() => vi.advanceTimersByTime(150))
    expect(result.current.audioBlocked).toBe(true)

    const context = FakeAudioContext.latest()
    context.resume.mockImplementation(async () => {
      context.setState('running')
    })

    act(() => {
      window.dispatchEvent(new Event('pointerup'))
    })
    await flush()

    expect(result.current.audioBlocked).toBe(false)
  })

  it('clears audioBlocked when AudioContext transitions to closed and keeps audioBlocked true if unlockAudio fails', async () => {
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
    class BlockedAudioContext extends FakeAudioContext {
      state = 'suspended'
      override resume = vi.fn(() => new Promise<void>(() => {}))
    }
    vi.stubGlobal('AudioContext', BlockedAudioContext)

    const { result } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    await flush()
    act(() => vi.advanceTimersByTime(150))
    expect(result.current.audioBlocked).toBe(true)

    const context = FakeAudioContext.latest()
    context.resume.mockImplementationOnce(async () => {
      throw new Error('NotAllowedError')
    })
    act(() => result.current.unlockAudio())
    await flush()
    expect(result.current.audioBlocked).toBe(true)

    act(() => context.setState('closed'))
    expect(result.current.audioBlocked).toBe(false)
    warnSpy.mockRestore()
  })

  it('calls onDone without flagging audioBlocked when AudioContext construction throws', () => {
    const errorSpy = vi.spyOn(console, 'error').mockImplementation(() => {})
    vi.stubGlobal('AudioContext', class {
      constructor() {
        throw new Error('Audio unavailable')
      }
    })

    const onDone = vi.fn()
    const { result } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP, onDone))

    expect(onDone).toHaveBeenCalledTimes(1)
    expect(result.current.audioBlocked).toBe(false)
    errorSpy.mockRestore()
  })

  it('clears a pending block timer on unmount without updating state afterward', async () => {
    class BlockedAudioContext extends FakeAudioContext {
      state = 'suspended'
      override resume = vi.fn(() => new Promise<void>(() => {}))
    }
    vi.stubGlobal('AudioContext', BlockedAudioContext)

    const { result, unmount } = renderHook(() => useExamAudio())
    act(() => result.current.playAudio(CLIP))
    await flush()
    unmount()

    expect(() => act(() => vi.advanceTimersByTime(200))).not.toThrow()
  })
})
