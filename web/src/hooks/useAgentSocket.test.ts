import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { renderHook, act } from '@testing-library/react'
import { useAgentSocket } from './useAgentSocket'
import { FakeAudioContext, FakeWebSocket } from '@/test/fakeSocket'
import { STORAGE_KEY_SPEAKING_SPEED, STORAGE_KEY_SPEAKING_SPEED_PENDING, STORAGE_KEY_VOICE } from '@/lib/storage'

describe('useAgentSocket', () => {
  const originalWebSocket = globalThis.WebSocket

  beforeEach(() => {
    window.localStorage.clear()
    FakeWebSocket.instances = []
    FakeAudioContext.instances = []
    globalThis.WebSocket = FakeWebSocket as unknown as typeof WebSocket
    vi.stubGlobal('AudioContext', FakeAudioContext)
    vi.useFakeTimers()
  })

  afterEach(() => {
    globalThis.WebSocket = originalWebSocket
    vi.restoreAllMocks()
    vi.unstubAllGlobals()
    vi.useRealTimers()
  })

  const connected = () => {
    const hook = renderHook(() => useAgentSocket())
    const ws = FakeWebSocket.latest()
    act(() => ws.open())
    return { ...hook, ws }
  }

  it('connects to the agent route and says hello', () => {
    const { result, ws } = connected()

    expect(ws.url).toBe('ws://localhost:8766/ws/agent')
    expect(result.current.state.connectionStatus).toBe('connected')
    expect(ws.sent()).toEqual([
      { type: 'agent_hello' },
      { type: 'voice' },
      { type: 'speaking_speed' },
    ])
  })

  it('connects to the WebSocket port the server put in the page URL', () => {
    window.history.replaceState(null, '', '/?ws=51001&mode=agent')
    try {
      renderHook(() => useAgentSocket())
      expect(FakeWebSocket.latest().url).toBe('ws://localhost:51001/ws/agent')
    } finally {
      window.history.replaceState(null, '', '/')
    }
  })

  it('asks for a draft only when told to, and keeps each draft the server returns', () => {  // S3
    const { result, ws } = connected()

    act(() => {
      result.current.sendAudio('UklGRg==', true)
      result.current.sendAudio('AAAA')
    })

    expect(ws.sent().slice(3)).toEqual([
      { type: 'turn_audio', format: 'wav', data: 'UklGRg==', review: true },
      { type: 'turn_audio', format: 'wav', data: 'AAAA' },
    ])
    expect(result.current.draft).toBeNull()
    act(() => ws.receive({ type: 'transcript_draft', text: 'list the files' }))
    expect(result.current.draft).toEqual({ id: 1, text: 'list the files' })
    act(() => ws.receive({ type: 'transcript_draft', text: 'list the files' }))
    expect(result.current.draft).toEqual({ id: 2, text: 'list the files' })
    expect(result.current.state.timeline).toEqual([])
  })

  it('sends every page action in the agent protocol', () => {
    const { result, ws } = connected()

    act(() => {
      result.current.pickFolder()
      result.current.start({ backend: 'claude-code', model: 'opus' }, 'C:\\work')
      result.current.sendText('list the files')
      result.current.sendAudio('UklGRg==')
      result.current.answerPermission('r1', true)
      result.current.interrupt()
    })

    expect(ws.sent().slice(3)).toEqual([
      { type: 'pick_folder' },
      { type: 'start_agent', backend: 'claude-code', model: 'opus', cwd: 'C:\\work' },
      { type: 'turn_text', text: 'list the files' },
      { type: 'turn_audio', format: 'wav', data: 'UklGRg==' },
      { type: 'permission_response', id: 'r1', allow: true },
      { type: 'interrupt' },
    ])
  })

  it('sends mode switches and answers to a voice-requested switch', () => {
    const { result, ws } = connected()
    act(() => ws.receive({ type: 'mode_switch_request', mode: 'exam', label: 'Exam' }))
    expect(result.current.state.modeRequest).toEqual({ mode: 'exam', label: 'Exam' })

    act(() => {
      result.current.switchMode('mentor')
      result.current.answerModeSwitch('exam', true)
    })

    expect(ws.sent().slice(3)).toEqual([
      { type: 'switch_mode', mode: 'mentor' },
      { type: 'mode_switch_response', mode: 'exam', allow: true },
    ])
    expect(result.current.state.modeRequest).toBeNull()
  })

  it('starts a session in the chosen mode', () => {
    const { result, ws } = connected()

    act(() => result.current.start({ backend: 'claude-code', model: 'opus' }, 'C:\\work', 'exam'))

    expect(ws.sent().at(-1)).toEqual({
      type: 'start_agent', backend: 'claude-code', model: 'opus', cwd: 'C:\\work', mode: 'exam',
    })
  })

  it('shows typed turns in the timeline and marks folder picks and answered prompts', () => {
    const { result, ws } = connected()
    act(() => ws.receive({ type: 'permission_request', id: 'r1', tool: 'Bash', title: 'Run', detail: '' }))

    act(() => {
      result.current.sendText('hello')
      result.current.pickFolder()
      result.current.answerPermission('r1', false)
    })

    expect(result.current.state.timeline.at(-1)).toMatchObject({ kind: 'user', text: 'hello' })
    expect(result.current.state.pickingFolder).toBe(true)
    expect(result.current.state.permissions).toEqual([])
  })

  it('feeds server messages to the state', () => {
    const { result, ws } = connected()

    act(() => {
      ws.receive({ type: 'agent_started', backend: 'claude-code', model: 'opus', cwd: 'C:\\work' })
      ws.receive({ type: 'agent_reply', text: 'Done.' })
    })

    expect(result.current.state.session?.cwd).toBe('C:\\work')
    expect(result.current.state.timeline.at(-1)).toMatchObject({ kind: 'reply', text: 'Done.' })
  })

  it('keeps the session commands the server lists and forgets them when another session starts', () => {
    const { result, ws } = connected()
    const listed = [{ name: 'tdd', description: 'Test-driven development', hint: '<feature>' }]

    act(() => ws.receive({ type: 'agent_commands', commands: listed }))
    expect(result.current.commands).toEqual(listed)

    act(() => ws.receive({ type: 'agent_started', backend: 'claude-code', model: 'opus', cwd: 'C:\work' }))
    expect(result.current.commands).toEqual([])
  })

  it('ignores malformed messages', () => {
    const { result, ws } = connected()
    const before = result.current.state

    act(() => {
      ws.onmessage?.(new MessageEvent('message', { data: 'not json' }))
      ws.receive([1, 2])
      ws.receive({ no: 'type' })
    })

    expect(result.current.state).toBe(before)
  })

  it('counts each listening phase so mic capture can re-arm', () => {
    const { result, ws } = connected()
    const start = result.current.listeningEpoch

    act(() => {
      ws.receive({ type: 'state', state: 'listening' })
      ws.receive({ type: 'state', state: 'thinking' })
      ws.receive({ type: 'state', state: 'listening' })
    })

    expect(result.current.listeningEpoch).toBe(start + 2)
  })

  it('plays speech and reports playback_done when the clip ends', async () => {
    const { ws } = connected()

    await act(async () => {
      ws.receive({ type: 'tts_audio', format: 'wav', data: 'UklGRg==' })
      await vi.runAllTimersAsync()
    })
    const source = FakeAudioContext.latest().sources[0]
    act(() => source.onended?.())

    expect(ws.sent()).toContainEqual({ type: 'playback_done' })
  })

  it('interrupting stops the speech that is playing', async () => {
    const { result, ws } = connected()
    await act(async () => {
      ws.receive({ type: 'tts_audio', format: 'wav', data: 'UklGRg==' })
      await vi.runAllTimersAsync()
    })
    const source = FakeAudioContext.latest().sources[0]

    act(() => result.current.interrupt())

    expect(source.stop).toHaveBeenCalled()
    expect(ws.sent()).toContainEqual({ type: 'playback_done' })
  })

  describe('spoken clip', () => {
    const clip = (text?: string) => ({ type: 'tts_audio', format: 'wav', data: 'UklGRg==', ...(text ? { text } : {}) })

    it('marks a reply clip when its sound begins and clears it when the clip ends', async () => {
      const { result, ws } = connected()

      await act(async () => {
        ws.receive(clip('**Bold** sentence.'))
        await vi.runAllTimersAsync()
      })
      expect(result.current.state.spoken?.text).toBe('**Bold** sentence.')

      act(() => FakeAudioContext.latest().sources[0].onended?.())
      expect(result.current.state.spoken).toBeNull()
      expect(ws.sent()).toContainEqual({ type: 'playback_done' })
    })

    it('clears the mark when the speech is interrupted', async () => {
      const { result, ws } = connected()
      await act(async () => {
        ws.receive(clip('Talking.'))
        await vi.runAllTimersAsync()
      })

      act(() => result.current.interrupt())

      expect(result.current.state.spoken).toBeNull()
    })

    it('clears the mark when the agent goes back to listening', async () => {
      const { result, ws } = connected()
      await act(async () => {
        ws.receive(clip('Talking.'))
        await vi.runAllTimersAsync()
      })

      act(() => ws.receive({ type: 'state', state: 'listening' }))

      expect(result.current.state.spoken).toBeNull()
    })

    it('marks nothing for a clip without text (an older server)', async () => {
      const { result, ws } = connected()

      await act(async () => {
        ws.receive(clip())
        await vi.runAllTimersAsync()
      })

      expect(result.current.state.spoken).toBeNull()
      act(() => FakeAudioContext.latest().sources[0].onended?.())
      expect(ws.sent()).toContainEqual({ type: 'playback_done' })
    })
  })

  describe('scenes', () => {
    const sceneClip = (index: number, seq: number) => ({
      type: 'tts_audio',
      format: 'wav',
      data: 'UklGRg==',
      step: { index, total: 2, id: `s${index}`, say: `Step ${index}.`, state: { code: { visible: true, lines: [index, index] } }, seq },
    })

    const withScene = () => {
      const hook = connected()
      act(() => hook.ws.receive({
        type: 'walkthrough', title: 'Two', objects: [{ id: 'code', primitive: 'code', params: { code: 'a\nb' }, hidden: false }], total: 2,
      }))
      return hook
    }

    it('shows the pointing a replayed step carries when its sound begins, not before', async () => {
      const { result, ws } = withScene()
      const target = { object: 'code', lines: [2, 2] as [number, number] }
      await act(async () => {
        ws.receive(sceneClip(1, 7))
        await vi.runAllTimersAsync()
      })
      act(() => FakeAudioContext.latest().sources[0].onended?.())
      act(() => ws.receive({ type: 'walkthrough_status', status: 'ended', reason: 'completed' }))
      expect(result.current.state.walkthrough?.pointing).toBeUndefined()

      const replay = sceneClip(1, 8)
      await act(async () => {
        ws.receive({ ...replay, step: { ...replay.step, pointing: [target] } })
        await vi.runAllTimersAsync()
      })
      expect(result.current.state.walkthrough?.pointing).toEqual([target])

      await act(async () => {
        ws.receive(sceneClip(2, 9))
        await vi.runAllTimersAsync()
      })
      expect(result.current.state.walkthrough?.pointing).toBeUndefined()
    })

    it('shows a step once its audio plays and reports the clip by its sequence number', async () => {
      const { result, ws } = withScene()
      await act(async () => {
        ws.receive(sceneClip(1, 7))
        await vi.runAllTimersAsync()
      })
      expect(result.current.state.walkthrough?.step?.id).toBe('s1')

      act(() => FakeAudioContext.latest().sources[0].onended?.())
      expect(ws.sent()).toContainEqual({ type: 'playback_done', seq: 7 })
    })

    it('a new step silences the clip still playing', async () => {
      const { ws } = withScene()
      await act(async () => {
        ws.receive(sceneClip(1, 7))
        await vi.runAllTimersAsync()
      })
      const first = FakeAudioContext.latest().sources[0]
      await act(async () => {
        ws.receive(sceneClip(2, 8))
        await vi.runAllTimersAsync()
      })
      expect(first.stop).toHaveBeenCalled()
    })

    it('sends the controls and silences the clip at once', async () => {
      const { result, ws } = withScene()
      await act(async () => {
        ws.receive(sceneClip(1, 7))
        await vi.runAllTimersAsync()
      })
      const source = FakeAudioContext.latest().sources[0]
      act(() => result.current.controlWalkthrough('pause'))
      expect(ws.sent()).toContainEqual({ type: 'walkthrough_control', action: 'pause' })
      expect(source.stop).toHaveBeenCalled()
    })

    it('an ended scene silences what is still playing', async () => {
      const { ws } = withScene()
      await act(async () => {
        ws.receive(sceneClip(1, 7))
        await vi.runAllTimersAsync()
      })
      const source = FakeAudioContext.latest().sources[0]
      act(() => ws.receive({ type: 'walkthrough_status', status: 'ended', reason: 'stopped' }))
      expect(source.stop).toHaveBeenCalled()
    })
  })

  it('clears a notice after a few seconds', () => {
    const { result, ws } = connected()

    act(() => ws.receive({ type: 'notice', text: 'Wait for the reply.' }))
    expect(result.current.state.notice).toBe('Wait for the reply.')

    act(() => vi.advanceTimersByTime(4000))
    expect(result.current.state.notice).toBeNull()
  })

  it('keeps retrying with backoff, also before the first connection', () => {
    const { result } = renderHook(() => useAgentSocket())

    act(() => FakeWebSocket.latest().drop())
    expect(result.current.state.connectionStatus).toBe('reconnecting')
    expect(FakeWebSocket.instances).toHaveLength(1)

    act(() => vi.advanceTimersByTime(500))
    expect(FakeWebSocket.instances).toHaveLength(2)

    act(() => FakeWebSocket.latest().drop())
    act(() => vi.advanceTimersByTime(999))
    expect(FakeWebSocket.instances).toHaveLength(2)
    act(() => vi.advanceTimersByTime(1))
    expect(FakeWebSocket.instances).toHaveLength(3)

    act(() => FakeWebSocket.latest().open())
    expect(result.current.state.connectionStatus).toBe('connected')
    expect(FakeWebSocket.latest().sent()).toEqual([
      { type: 'agent_hello' },
      { type: 'voice' },
      { type: 'speaking_speed' },
    ])
  })

  it('on a page pinned to its server with ?ws, gives up once that server is gone', () => {
    window.history.replaceState(null, '', '/?ws=51001&mode=agent')
    try {
      const { result } = renderHook(() => useAgentSocket())
      act(() => FakeWebSocket.latest().open())
      act(() => FakeWebSocket.latest().drop())

      for (let attempt = 1; attempt < 5; attempt++) {
        act(() => vi.advanceTimersByTime(5000))
        act(() => FakeWebSocket.latest().drop())
      }
      expect(result.current.state.connectionStatus).toBe('gone')

      const count = FakeWebSocket.instances.length
      act(() => vi.advanceTimersByTime(60_000))
      expect(FakeWebSocket.instances).toHaveLength(count)
    } finally {
      window.history.replaceState(null, '', '/')
    }
  })

  it('stays closed when a newer page takes over, instead of taking it back', () => {
    const { result, ws } = connected()

    act(() => ws.drop({ code: 1000, reason: 'Replaced by a new page' }))
    expect(result.current.state.connectionStatus).toBe('replaced')

    act(() => vi.advanceTimersByTime(30_000))
    expect(FakeWebSocket.instances).toHaveLength(1)
    expect(result.current.state.connectionStatus).toBe('replaced')
  })

  it('stops reconnecting after unmount', () => {
    const { unmount } = renderHook(() => useAgentSocket())
    const ws = FakeWebSocket.latest()

    unmount()
    act(() => vi.advanceTimersByTime(10_000))

    expect(ws.close).toHaveBeenCalled()
    expect(FakeWebSocket.instances).toHaveLength(1)
  })

  it('sends { type: "voice" } on open with nothing stored', () => {
    const { ws } = connected()
    expect(ws.sent()).toEqual([
      { type: 'agent_hello' },
      { type: 'voice' },
      { type: 'speaking_speed' },
    ])
  })

  it('sends { type: "voice", voice: "dora" } on open when dora is stored', () => {
    window.localStorage.setItem(STORAGE_KEY_VOICE, 'dora')
    const { ws } = connected()
    expect(ws.sent()).toEqual([
      { type: 'agent_hello' },
      { type: 'voice', voice: 'dora' },
      { type: 'speaking_speed' },
    ])
  })

  it('does not resend the cached speed on open: only queries, and still shows the cache', () => {
    window.localStorage.setItem(STORAGE_KEY_SPEAKING_SPEED, 'slow')
    const { result, ws } = connected()
    expect(result.current.speakingSpeed).toBe('slow')
    expect(ws.sent()).toContainEqual({ type: 'speaking_speed' })
    expect(ws.sent()).not.toContainEqual({ type: 'speaking_speed', speed: 'slow' })
  })

  // The speed is never PUT to /api/preferences; storage.test.ts pins that at the source.
  it('sends a chosen speed and caches it', () => {
    const { result, ws } = connected()

    act(() => result.current.setSpeakingSpeed('relaxed'))

    expect(window.localStorage.getItem(STORAGE_KEY_SPEAKING_SPEED)).toBe('relaxed')
    expect(result.current.speakingSpeed).toBe('relaxed')
    expect(ws.sent()).toContainEqual({ type: 'speaking_speed', speed: 'relaxed' })
  })

  it('reconnect without a pending choice only queries, even when localStorage holds an older speed', () => {
    const { ws } = connected()
    window.localStorage.setItem(STORAGE_KEY_SPEAKING_SPEED, 'relaxed')

    act(() => ws.drop())
    act(() => vi.advanceTimersByTime(500))
    const reconnected = FakeWebSocket.latest()
    act(() => reconnected.open())

    expect(reconnected.sent()).toContainEqual({ type: 'speaking_speed' })
    expect(reconnected.sent()).not.toContainEqual({ type: 'speaking_speed', speed: 'relaxed' })
  })

  it('sends a choice made while disconnected when the socket reconnects', () => {
    const { result, ws } = connected()
    act(() => ws.drop())

    act(() => result.current.setSpeakingSpeed('relaxed'))
    act(() => vi.advanceTimersByTime(500))
    const reconnected = FakeWebSocket.latest()
    act(() => reconnected.open())

    expect(reconnected.sent()).toContainEqual({ type: 'speaking_speed', speed: 'relaxed' })
  })

  it('keeps an unconfirmed choice across a page reload and resends it', () => {
    const first = connected()
    act(() => first.ws.drop())
    act(() => first.result.current.setSpeakingSpeed('slow'))
    expect(window.localStorage.getItem(STORAGE_KEY_SPEAKING_SPEED_PENDING)).toBe('slow')
    first.unmount()

    const second = connected()
    expect(second.ws.sent()).toContainEqual({ type: 'speaking_speed', speed: 'slow' })

    act(() => second.ws.receive({ type: 'speaking_speed', speed: 'relaxed' }))
    expect(second.result.current.speakingSpeed).toBe('slow')
    act(() => second.ws.receive({ type: 'speaking_speed', speed: 'slow' }))
    expect(window.localStorage.getItem(STORAGE_KEY_SPEAKING_SPEED_PENDING)).toBeNull()
    expect(window.localStorage.getItem(STORAGE_KEY_SPEAKING_SPEED)).toBe('slow')
  })

  it('a confirming reply clears the pending choice so the next reconnect only queries', () => {
    const { result, ws } = connected()
    act(() => result.current.setSpeakingSpeed('slow'))
    act(() => ws.receive({ type: 'speaking_speed', speed: 'slow' }))

    act(() => ws.drop())
    act(() => vi.advanceTimersByTime(500))
    const reconnected = FakeWebSocket.latest()
    act(() => reconnected.open())

    expect(reconnected.sent()).toContainEqual({ type: 'speaking_speed' })
    expect(reconnected.sent()).not.toContainEqual({ type: 'speaking_speed', speed: 'slow' })
  })

  it('ignores a stale reply that differs from a pending choice', () => {
    const { result, ws } = connected()
    act(() => result.current.setSpeakingSpeed('slow'))

    act(() => ws.receive({ type: 'speaking_speed', speed: 'relaxed' }))
    expect(result.current.speakingSpeed).toBe('slow')
    expect(window.localStorage.getItem(STORAGE_KEY_SPEAKING_SPEED)).toBe('slow')

    act(() => ws.receive({ type: 'speaking_speed', speed: 'slow' }))
    expect(result.current.speakingSpeed).toBe('slow')
  })

  it('caches a server reply in localStorage', () => {
    const { result, ws } = connected()
    act(() => ws.receive({ type: 'speaking_speed', speed: 'relaxed' }))
    expect(result.current.speakingSpeed).toBe('relaxed')
    expect(window.localStorage.getItem(STORAGE_KEY_SPEAKING_SPEED)).toBe('relaxed')
  })

  it('queries speaking speed without overwriting server when unset and syncs from server reply', () => {
    const { result, ws } = connected()
    expect(ws.sent()).toContainEqual({ type: 'speaking_speed' })
    expect(ws.sent()).not.toContainEqual({ type: 'speaking_speed', speed: 'normal' })

    act(() => ws.receive({ type: 'speaking_speed', speed: 'slow' }))
    expect(result.current.speakingSpeed).toBe('slow')
  })

  it('preserves chosen speaking speed across reconnect when localStorage is blocked', () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => { throw new Error('blocked') })
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('blocked') })
    const { result, ws } = connected()

    act(() => result.current.setSpeakingSpeed('slow'))
    expect(result.current.speakingSpeed).toBe('slow')

    act(() => ws.drop())
    act(() => vi.advanceTimersByTime(500))
    const reconnected = FakeWebSocket.latest()
    act(() => reconnected.open())

    expect(reconnected.sent()).toContainEqual({ type: 'speaking_speed', speed: 'slow' })
    expect(result.current.speakingSpeed).toBe('slow')
  })

  it('updates voices when receiving a voices message', () => {
    const { result, ws } = connected()
    expect(result.current.voices).toEqual({ voices: [], current: null })

    act(() => {
      ws.receive({
        type: 'voices',
        voices: [
          { id: 'alex-dora', label: 'Alex 75% + Dora 25%' },
          { id: 'santa', label: 'Santa' },
        ],
        current: 'alex-dora',
      })
    })

    expect(result.current.voices).toEqual({
      voices: [
        { id: 'alex-dora', label: 'Alex 75% + Dora 25%' },
        { id: 'santa', label: 'Santa' },
      ],
      current: 'alex-dora',
    })
  })

  it('setVoice stores in localStorage, sends voice message, and updates current optimistically', () => {
    const { result, ws } = connected()

    act(() => {
      result.current.setVoice('santa')
    })

    expect(window.localStorage.getItem(STORAGE_KEY_VOICE)).toBe('santa')
    expect(ws.sent()).toContainEqual({ type: 'voice', voice: 'santa' })
    expect(result.current.voices.current).toBe('santa')
  })

  it('streams the utterance so far as a partial turn', () => {
    const { result, ws } = connected()

    act(() => result.current.sendAudioPartial('UklGRg=='))

    expect(ws.sent().slice(3)).toEqual([{ type: 'turn_audio_partial', format: 'wav', data: 'UklGRg==' }])
  })

  it('exposes the provisional transcript the server sends and clears it with the final', () => {
    const { result, ws } = connected()

    act(() => ws.receive({ type: 'transcript', text: 'list the', final: false }))
    expect(result.current.state.liveTranscript).toBe('list the')

    act(() => ws.receive({ type: 'transcript', text: 'list the files', final: true }))
    expect(result.current.state.liveTranscript).toBeNull()
  })
})

