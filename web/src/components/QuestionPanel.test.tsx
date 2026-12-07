import { describe, it, expect, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QuestionPanel } from './QuestionPanel'
import type { QuestionData, TranscriptData } from '@/types/exam'

describe('QuestionPanel', () => {
  const sampleQuestion: QuestionData = {
    index: 3,
    total: 10,
    text: 'What is a race condition in multi-threaded programming?',
  }

  const sampleTranscript: TranscriptData = {
    text: 'A race condition occurs when multiple threads access shared data concurrently.',
    final: true,
  }

  it('renders question header, text and transcript correctly', () => {
    render(
      <QuestionPanel
        question={sampleQuestion}
        transcript={sampleTranscript}
        protocolState="speaking"
        onReanswer={vi.fn()}
      />
    )

    expect(screen.getByTestId('question-index')).toHaveTextContent('Question 3/10')
    expect(screen.getByTestId('question-text')).toHaveTextContent(sampleQuestion.text)
    expect(screen.getByTestId('transcript-text')).toHaveTextContent(sampleTranscript.text)
  })

  it('triggers onReanswer when Re-answer button is clicked', async () => {
    const user = userEvent.setup()
    const onReanswer = vi.fn()

    render(
      <QuestionPanel
        question={sampleQuestion}
        transcript={sampleTranscript}
        protocolState="idle"
        onReanswer={onReanswer}
      />
    )

    const reanswerBtn = screen.getByTestId('reanswer-button')
    await user.click(reanswerBtn)

    expect(onReanswer).toHaveBeenCalledTimes(1)
  })

  it('displays placeholder text when question is not loaded yet', () => {
    render(
      <QuestionPanel
        question={null}
        transcript={{ text: '', final: false }}
        protocolState="idle"
        onReanswer={vi.fn()}
      />
    )

    expect(screen.getByTestId('question-index')).toHaveTextContent('Waiting for exam question')
    expect(screen.getByTestId('question-text')).toHaveTextContent('Connecting to examiner server...')
  })

  it('leaves question code to the code pane and wraps long text', () => {
    render(
      <QuestionPanel
        question={{ ...sampleQuestion, code: 'print(42)' }}
        transcript={{ text: 'y'.repeat(500), final: true }}
        protocolState="listening"
        onReanswer={vi.fn()}
      />
    )

    expect(screen.getByTestId('question-panel')).not.toHaveTextContent('print(42)')
    expect(screen.getByTestId('question-panel')).toHaveClass('min-w-0')
    expect(screen.getByTestId('question-text')).toHaveClass('[overflow-wrap:anywhere]')
    expect(screen.getByTestId('transcript-text')).toHaveClass('[overflow-wrap:anywhere]')
  })

  it('triggers re-answer with the R key, but not while typing in a field', async () => {
    const onReanswer = vi.fn()
    const user = userEvent.setup()
    render(
      <>
        <input data-testid="field" />
        <QuestionPanel
          question={sampleQuestion}
          transcript={sampleTranscript}
          protocolState="listening"
          onReanswer={onReanswer}
        />
      </>
    )

    await user.keyboard('r')
    expect(onReanswer).toHaveBeenCalledTimes(1)

    await user.click(screen.getByTestId('field'))
    await user.keyboard('r')
    expect(onReanswer).toHaveBeenCalledTimes(1)
  })

  it('shows no counter when the question is not numbered', () => {
    render(
      <QuestionPanel
        question={{ text: 'Shall we continue?' }}
        transcript={{ text: '', final: false }}
        protocolState="listening"
        onReanswer={vi.fn()}
      />
    )
    expect(screen.queryByTestId('question-index')).not.toBeInTheDocument()
    expect(screen.getByTestId('question-text')).toHaveTextContent('Shall we continue?')
  })

  it('renders options under the question and sends a single choice on click', async () => {
    const user = userEvent.setup()
    const onChoose = vi.fn()
    render(
      <QuestionPanel
        question={{ text: 'Merge it?', options: ['Yes', 'No'] }}
        transcript={{ text: '', final: false }}
        protocolState="listening"
        onReanswer={vi.fn()}
        canAnswer
        onChoose={onChoose}
      />
    )
    await user.click(screen.getByRole('button', { name: 'No' }))
    expect(onChoose).toHaveBeenCalledWith(['No'])
  })

  it('does not carry a picked option into the next question with the same text', async () => {
    const user = userEvent.setup()
    const onChoose = vi.fn()
    const transcript = { text: '', final: false }
    const first: QuestionData = { id: 1, text: 'Continue?', options: ['Yes', 'No'] }
    const second: QuestionData = { id: 2, text: 'Continue?', options: ['Maybe', 'Later'] }
    const { rerender } = render(
      <QuestionPanel question={first} transcript={transcript} protocolState="listening" onReanswer={vi.fn()} canAnswer onChoose={onChoose} />
    )
    await user.click(screen.getByRole('button', { name: 'Yes' }))
    rerender(
      <QuestionPanel question={first} transcript={transcript} protocolState="listening" onReanswer={vi.fn()} canAnswer sentChoice={['Yes']} onChoose={onChoose} />
    )
    expect(screen.getByRole('button', { name: 'Yes' })).toBeDisabled()

    rerender(
      <QuestionPanel question={second} transcript={transcript} protocolState="listening" onReanswer={vi.fn()} canAnswer sentChoice={null} onChoose={onChoose} />
    )

    for (const name of ['Maybe', 'Later']) {
      const button = screen.getByRole('button', { name })
      expect(button).toBeEnabled()
      expect(button).toHaveAttribute('aria-pressed', 'false')
    }
  })

  it('locks the options once the question is answered', () => {
    render(
      <QuestionPanel
        question={{ id: 1, text: 'Continue?', options: ['Yes', 'No'] }}
        transcript={{ text: 'yes', final: true }}
        protocolState="thinking"
        onReanswer={vi.fn()}
        canAnswer
        answered
      />
    )
    expect(screen.getByRole('button', { name: 'Yes' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'No' })).toBeDisabled()
  })
})
