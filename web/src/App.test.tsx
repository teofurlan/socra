import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { render, screen, act, fireEvent } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import App from './App'
import { STORAGE_KEY_MODE } from './lib/storage'
import { FakeAudioContext } from '@/test/fakeSocket'

class MockWebSocket {
  static instances: MockWebSocket[] = []
  static OPEN = 1
  static CLOSED = 3

  url: string
  readyState: number = MockWebSocket.OPEN
  send = vi.fn()
  close = vi.fn()

  onopen: ((event: Event) => void) | null = null
  onmessage: ((event: MessageEvent) => void) | null = null
  onerror: ((event: Event) => void) | null = null
  onclose: ((event: CloseEvent) => void) | null = null

  constructor(url: string) {
    this.url = url
    MockWebSocket.instances.push(this)
    // Auto trigger open on next tick
    setTimeout(() => {
      this.onopen?.(new Event('open'))
    }, 0)
  }

  simulateMessage(data: unknown) {
    this.onmessage?.(new MessageEvent('message', { data: JSON.stringify(data) }))
  }
}

describe('App Integration', () => {
  const originalWebSocket = globalThis.WebSocket

  beforeEach(() => {
    window.localStorage.clear()
    MockWebSocket.instances = []
    globalThis.WebSocket = MockWebSocket as unknown as typeof WebSocket
  })

  afterEach(() => {
    globalThis.WebSocket = originalWebSocket
    vi.restoreAllMocks()
  })

  it('defaults to auto mode and persists mode changes in localStorage', async () => {
    const user = userEvent.setup()
    render(<App />)

    expect(document.querySelector('.shell > .background-pattern')).toHaveAttribute('aria-hidden', 'true')

    // Settings live behind the gear button
    await user.click(screen.getByTestId('settings-button'))

    // Initial state: auto is active
    const autoBtn = screen.getByTestId('mode-auto')
    const pttBtn = screen.getByTestId('mode-ptt')
    expect(autoBtn).toHaveAttribute('aria-checked', 'true')
    expect(pttBtn).toHaveAttribute('aria-checked', 'false')

    // Switch to push-to-talk
    await user.click(pttBtn)

    expect(pttBtn).toHaveAttribute('aria-checked', 'true')
    expect(autoBtn).toHaveAttribute('aria-checked', 'false')
    expect(window.localStorage.getItem(STORAGE_KEY_MODE)).toBe('push-to-talk')

    // Push to talk control should now be visible
    expect(screen.getByTestId('ptt-button')).toBeInTheDocument()
  })

  it('keeps the voice stage outside the scrolling conversation', () => {
    render(<App />)
    const stage = document.querySelector('.voice-stage')!
    expect(stage.querySelector('[data-testid="orb-visualizer"]')).toBeInTheDocument()
    expect(stage.querySelector('[data-testid="state-label"]')).toBeInTheDocument()
    expect(stage.closest('.shell-scroll')).toBeNull()
  })

  it('shows the title Socra and hides settings until the gear is opened', async () => {
    const user = userEvent.setup()
    render(<App />)
    expect(screen.getByRole('heading', { name: 'Socra' })).toBeInTheDocument()
    expect(screen.queryByTestId('settings-panel')).not.toBeInTheDocument()
    await user.click(screen.getByTestId('settings-button'))
    expect(screen.getByTestId('settings-panel')).toBeInTheDocument()
    await user.keyboard('{Escape}')
    expect(screen.queryByTestId('settings-panel')).not.toBeInTheDocument()
  })

  it('updates the accessible connection indicator from WebSocket events', () => {
    render(<App />)
    const ws = MockWebSocket.instances[0]
    expect(screen.getByRole('status', { name: 'Connection: Connecting...' })).toBeVisible()

    act(() => ws.onopen?.(new Event('open')))
    expect(screen.getByRole('status', { name: 'Connection: Connected' })).toBeVisible()
    expect(screen.queryByRole('status', { name: 'Connection: Connecting...' })).not.toBeInTheDocument()

    act(() => ws.onclose?.(new CloseEvent('close')))
    expect(screen.getByRole('status', { name: 'Connection: Reconnecting…' })).toBeVisible()
    expect(screen.queryByRole('status', { name: 'Connection: Connected' })).not.toBeInTheDocument()
  })

  it('persists the chosen orb palette', async () => {
    const user = userEvent.setup()
    render(<App />)
    await user.click(screen.getByTestId('settings-button'))
    await user.click(screen.getByTestId('palette-orchid'))
    expect(window.localStorage.getItem('socra_orb_palette')).toBe('orchid')
    expect(screen.getByTestId('palette-orchid')).toHaveAttribute('aria-checked', 'true')
  })

  it('switches the particles to the sound wave from settings and remembers it', async () => {
    const user = userEvent.setup()
    render(<App />)
    expect(screen.getByTestId('particle-visualizer')).toHaveAttribute('data-shape', 'sphere')
    await user.click(screen.getByTestId('settings-button'))
    await user.click(screen.getByTestId('shape-wave'))
    expect(window.localStorage.getItem('socra_shape')).toBe('wave')
    expect(screen.getByTestId('particle-visualizer')).toHaveAttribute('data-shape', 'wave')
  })

  it.each(['particle-lines', 'particle-letters', 'particle-grid'])('loads with the retired look %s still stored and offers no look', async (look) => {
    window.localStorage.setItem('socra_visualizer', look)
    const user = userEvent.setup()
    render(<App />)
    expect(screen.getByTestId('particle-visualizer')).toBeInTheDocument()
    await user.click(screen.getByTestId('settings-button'))
    expect(screen.queryByRole('radiogroup', { name: 'Visualizer' })).toBeNull()
    expect(screen.getByRole('radiogroup', { name: 'Shape' })).toBeInTheDocument()
  })

  it('updates state, question, and transcript from WebSocket messages', async () => {
    render(<App />)

    // Wait for ws instance
    expect(MockWebSocket.instances.length).toBeGreaterThan(0)
    const ws = MockWebSocket.instances[0]

    // Simulate incoming question
    act(() => {
      ws.simulateMessage({
        type: 'question',
        index: 3,
        total: 10,
        text: 'What is an atomic operation?',
      })
      ws.simulateMessage({
        type: 'state',
        state: 'speaking',
      })
    })

    expect(screen.getByTestId('question-index')).toHaveTextContent('Question 3/10')
    expect(screen.getByTestId('question-text')).toHaveTextContent('What is an atomic operation?')
    expect(screen.getByTestId('orb-visualizer')).toHaveAttribute('data-protocol-state', 'speaking')

    // Simulate transcript
    act(() => {
      ws.simulateMessage({
        type: 'transcript',
        text: '  Umm... a THREAD?\nNo, a process — I think.  ',
        final: true,
      })
    })

    expect(screen.getByTestId('transcript-text').textContent).toBe(
      '  Umm... a THREAD?\nNo, a process — I think.  '
    )
  })

  it('sends {"type":"reanswer"} when Re-answer button is clicked', async () => {
    const user = userEvent.setup()
    render(<App />)

    const ws = MockWebSocket.instances[0]

    const reanswerBtn = screen.getByTestId('reanswer-button')
    await user.click(reanswerBtn)

    expect(ws.send).toHaveBeenCalledWith(JSON.stringify({ type: 'reanswer' }))
  })
  it('shows the finished screen over WebSocket and accepts the next exam question', () => {
    render(<App />)
    const ws = MockWebSocket.instances[0]
    act(() => {
      ws.simulateMessage({ type: 'question', index: 1, total: 1, text: 'Read this code.', code: 'print(42)' })
    })
    expect(screen.getByRole('region', { name: 'Question code' })).toHaveTextContent('print(42)')
    act(() => {
      ws.simulateMessage({ type: 'state', state: 'idle' })
      ws.simulateMessage({ type: 'finished' })
    })
    expect(screen.getByText('Exam finished')).toBeInTheDocument()
    expect(screen.queryByTestId('question-panel')).not.toBeInTheDocument()
    expect(screen.queryByTestId('reanswer-button')).not.toBeInTheDocument()
    act(() => ws.simulateMessage({ type: 'question', index: 1, total: 2, text: 'New exam.' }))
    expect(screen.queryByText('Exam finished')).not.toBeInTheDocument()
    expect(screen.getByTestId('question-text')).toHaveTextContent('New exam.')
    expect(screen.queryByRole('region', { name: 'Question code' })).not.toBeInTheDocument()
  })

  it('switches to the light theme from settings and remembers it', async () => {
    const user = userEvent.setup()
    render(<App />)
    await user.click(screen.getByTestId('settings-button'))
    await user.click(screen.getByTestId('theme-light'))

    expect(document.documentElement.dataset.theme).toBe('light')
    expect(window.localStorage.getItem('socra_theme')).toBe('light')
  })

  it('changes speaking speed from settings, remembers it, and notifies the server', async () => {
    const user = userEvent.setup()
    render(<App />)
    const ws = MockWebSocket.instances[0]
    await user.click(screen.getByTestId('settings-button'))
    expect(screen.getByTestId('speaking-speed-normal')).toHaveAttribute('aria-checked', 'true')

    await user.click(screen.getByTestId('speaking-speed-slow'))

    expect(screen.getByTestId('speaking-speed-slow')).toHaveAttribute('aria-checked', 'true')
    expect(window.localStorage.getItem('socra_speaking_speed')).toBe('slow')
    expect(ws.send).toHaveBeenCalledWith(JSON.stringify({ type: 'speaking_speed', speed: 'slow' }))
  })

  it('sends a typed answer from the prompt line', async () => {
    const user = userEvent.setup()
    render(<App />)
    const ws = MockWebSocket.instances[0]
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
    act(() => {
      ws.simulateMessage({ type: 'question', index: 1, total: 2, text: 'What is a mutex?' })
      ws.simulateMessage({ type: 'state', state: 'listening' })
    })

    await user.type(screen.getByLabelText('Type your answer'), 'A lock for one thread at a time{Enter}')

    expect(ws.send).toHaveBeenCalledWith(JSON.stringify({ type: 'answer_text', text: 'A lock for one thread at a time' }))
    expect(screen.getByLabelText('Type your answer')).toHaveValue('')
  })

  it('shows question code in a code pane beside the question', () => {
    render(<App />)
    const ws = MockWebSocket.instances[0]
    act(() => ws.simulateMessage({ type: 'question', index: 1, total: 1, text: 'Read this code.', code: 'print(42)' }))

    expect(screen.getByRole('region', { name: 'Question code' })).toHaveTextContent('print(42)')
    expect(screen.getByTestId('question-panel')).not.toHaveTextContent('print(42)')
  })

  it('renders notice banner when notice message is received', () => {
    render(<App />)
    const ws = MockWebSocket.instances[0]
    expect(screen.queryByTestId('notice-banner')).not.toBeInTheDocument()

    act(() => {
      ws.simulateMessage({
        type: 'notice',
        text: "Didn't catch that. Please answer again.",
      })
    })

    const banner = screen.getByTestId('notice-banner')
    expect(banner).toBeInTheDocument()
    expect(banner).toHaveTextContent("Didn't catch that. Please answer again.")
  })

  describe('walkthrough', () => {
    const start = () => {
      render(<App />)
      const ws = MockWebSocket.instances[0]
      act(() => {
        ws.simulateMessage({ type: 'walkthrough', title: 'Three lines', objects: [{ id: 'code', primitive: 'code', params: { code: 'one\ntwo\nthree', language: 'python' }, hidden: false }], total: 2 })
        ws.simulateMessage({ type: 'walkthrough_step', index: 1, total: 2, id: 's1', say: 'The middle one.', state: { code: { visible: true, lines: [2, 2] } } })
      })
      return ws
    }

    it('shows the code with the step lines highlighted and what is being said', () => {
      start()
      const pane = screen.getByRole('region', { name: 'Walkthrough code' })
      const lines = Array.from(pane.querySelectorAll('code > span'))
      expect(lines.map((line) => line.hasAttribute('data-focused'))).toEqual([false, true, false])
      expect(screen.getByTestId('walkthrough-panel')).toHaveTextContent('The middle one.')
      expect(screen.queryByTestId('question-panel')).not.toBeInTheDocument()
    })

    it('points the particles at the focused lines while the scene plays, and lets go once it ends', () => {
      const ws = start()
      const visualizer = screen.getByTestId('particle-visualizer')
      expect(visualizer).toHaveAttribute('data-figures', 'focus:code:2-2')
      expect(document.querySelector('pre[data-scene-object="code"]')).toBeInTheDocument()
      act(() => ws.simulateMessage({ type: 'walkthrough_status', status: 'ended', reason: 'completed' }))
      // The last step stays up after a completed scene, until the user answers.
      expect(visualizer).toHaveAttribute('data-figures', 'focus:code:2-2')
      act(() => ws.simulateMessage({ type: 'transcript', text: 'because', final: true }))
      expect(visualizer).toHaveAttribute('data-figures', '')
    })

    it('clears the figures at once when the scene was stopped', () => {
      const ws = start()
      act(() => ws.simulateMessage({ type: 'walkthrough_status', status: 'ended', reason: 'stopped' }))
      expect(screen.getByTestId('particle-visualizer')).toHaveAttribute('data-figures', '')
    })

    it('forms the headline with the particles and keeps its text for screen readers', () => {
      const ws = start()
      act(() => {
        ws.simulateMessage({ type: 'walkthrough', title: 'T', objects: [{ id: 'h', primitive: 'headline', params: { text: 'Big idea' }, hidden: false }, { id: 'code', primitive: 'code', params: { code: 'one\ntwo\nthree', language: 'python' }, hidden: false }], total: 2 })
        ws.simulateMessage({ type: 'walkthrough_step', index: 1, total: 2, id: 's1', say: 'Hi.', state: { h: { visible: true, text: 'Big idea' }, code: { visible: true, lines: [2, 2] } } })
      })
      expect(screen.getByTestId('particle-visualizer').getAttribute('data-figures')).toMatch(/^headline:h:Big idea focus:code:2-2$/)
      const text = screen.getByTestId('scene-headline')
      expect(text).toHaveTextContent('Big idea')
      expect(text).toHaveAttribute('aria-live', 'polite')
      act(() => ws.simulateMessage({ type: 'walkthrough_status', status: 'ended', reason: 'completed' }))
      expect(screen.getByTestId('scene-headline')).toHaveTextContent('Big idea')
      act(() => ws.simulateMessage({ type: 'transcript', text: 'because', final: true }))
      expect(screen.getByTestId('particle-visualizer')).toHaveAttribute('data-figures', '')
      expect(screen.queryByTestId('scene-headline')).not.toBeInTheDocument()
    })

    it('hides the code panel while the step hides its object', () => {
      const ws = start()
      act(() => ws.simulateMessage({ type: 'walkthrough_step', index: 2, total: 2, id: 's2', say: 'Gone.', state: { code: { visible: false, lines: null } } }))
      expect(document.querySelector('.code-slot')).toHaveAttribute('aria-hidden', 'true')
    })

    it('sends the control buttons to the server', async () => {
      const user = userEvent.setup()
      const ws = start()
      await user.click(screen.getByRole('button', { name: 'Repeat' }))
      expect(ws.send).toHaveBeenCalledWith(JSON.stringify({ type: 'walkthrough_control', action: 'repeat' }))
    })

    it('lets the user type a command while it runs', async () => {
      const user = userEvent.setup()
      const ws = start()
      await user.type(screen.getByLabelText('Type your answer'), 'back{Enter}')
      expect(ws.send).toHaveBeenCalledWith(JSON.stringify({ type: 'answer_text', text: 'back' }))
    })

    it('goes back to the question view when the next question arrives', () => {
      const ws = start()
      act(() => ws.simulateMessage({ type: 'question', index: 1, total: 1, text: 'Why?' }))
      expect(screen.queryByTestId('walkthrough-panel')).not.toBeInTheDocument()
      expect(screen.getByTestId('question-panel')).toHaveTextContent('Why?')
    })
  })

  it('shows no counter for an unnumbered question and sends a clicked option', async () => {
    const user = userEvent.setup()
    render(<App />)
    const ws = MockWebSocket.instances[0]
    act(() => {
      ws.simulateMessage({ type: 'question', id: 3, text: 'Merge it?', options: ['Yes', 'No'] })
      ws.simulateMessage({ type: 'state', state: 'listening' })
    })
    expect(screen.queryByTestId('question-index')).not.toBeInTheDocument()
    expect(screen.queryByText(/^Question \d/)).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Yes' }))
    expect(ws.send).toHaveBeenCalledWith('{"type":"answer_choice","id":3,"choice":["Yes"]}')
  })

  it('locks the options after a final transcript and unlocks them on re-answer', async () => {
    const user = userEvent.setup()
    render(<App />)
    const ws = MockWebSocket.instances[0]
    act(() => {
      ws.simulateMessage({ type: 'question', id: 3, text: 'Merge it?', options: ['Yes', 'No'] })
      ws.simulateMessage({ type: 'state', state: 'listening' })
    })
    expect(screen.getByRole('button', { name: 'Yes' })).toBeEnabled()

    act(() => ws.simulateMessage({ type: 'transcript', text: 'yes please', final: true }))
    expect(screen.getByRole('button', { name: 'Yes' })).toBeDisabled()

    await user.click(screen.getByTestId('reanswer-button'))
    expect(screen.getByRole('button', { name: 'Yes' })).toBeEnabled()
  })

  it('shows a reloaded question that was already answered with its options locked', () => {
    render(<App />)
    const ws = MockWebSocket.instances[0]
    act(() => {
      ws.simulateMessage({
        type: 'question', id: 3, text: 'Merge it?', options: ['Yes', 'No'], answered: true, choice: ['No'],
      })
      ws.simulateMessage({ type: 'state', state: 'thinking' })
    })
    expect(screen.getByRole('button', { name: 'Yes' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'No' })).toBeDisabled()
    expect(screen.getByText('Sent: No')).toBeInTheDocument()
  })

  it('shows an unlock banner when browser autoplay blocks audio and clears it on button click', async () => {
    vi.useFakeTimers()
    FakeAudioContext.instances = []
    class BlockedAudioContext extends FakeAudioContext {
      state = 'suspended'
      override resume = vi.fn(() => new Promise<void>(() => {}))
    }
    vi.stubGlobal('AudioContext', BlockedAudioContext)
    try {
      render(<App />)
      const ws = MockWebSocket.instances[0]
      act(() => {
        ws.simulateMessage({ type: 'tts_audio', format: 'wav', data: btoa('RIFF') })
      })
      await act(async () => {
        await Promise.resolve()
        await Promise.resolve()
      })
      act(() => vi.advanceTimersByTime(150))

      expect(screen.getByTestId('audio-blocked-banner')).toBeVisible()
      const enableBtn = screen.getByTestId('enable-audio-button')
      expect(enableBtn).toBeVisible()

      const context = FakeAudioContext.latest()
      context.resume.mockImplementation(async () => {
        context.setState('running')
      })

      // fireEvent.click does not dispatch pointerdown, so this pins the button's onEnable wiring.
      fireEvent.click(enableBtn)
      await act(async () => {
        await Promise.resolve()
      })

      expect(screen.queryByTestId('audio-blocked-banner')).not.toBeInTheDocument()
    } finally {
      vi.useRealTimers()
      vi.unstubAllGlobals()
    }
  })
})
