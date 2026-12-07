import { useState } from 'react'

export interface AnswerOptionsProps {
  options: string[]
  /** Several options may be picked; they are toggled and sent with Confirm. */
  multiple: boolean
  /** What was sent for this question, or null while it is still open. */
  sent: string[] | null
  /** True while an answer is not accepted. */
  disabled: boolean
  /** Changes when a new question arrives, so a half-made selection does not carry over. */
  resetKey?: unknown
  onSubmit: (choice: string[]) => void
}

/**
 * One button per option under the question. A single-select option sends on click; a multiple
 * one toggles and sends the picked options, in option order, with Confirm. Unlike the settings
 * ChoiceList, nothing is sent by arrow keys: an answer is one deliberate action.
 */
export function AnswerOptions({ options, multiple, sent, disabled, resetKey, onSubmit }: AnswerOptionsProps) {
  const [picked, setPicked] = useState<string[]>([])
  // Drop a half-made selection when a new question arrives (adjusting state during render).
  const [seenKey, setSeenKey] = useState(resetKey)
  if (seenKey !== resetKey) {
    setSeenKey(resetKey)
    setPicked([])
  }

  const locked = disabled || sent !== null
  const selected = sent ?? picked

  const toggle = (option: string) =>
    setPicked((current) => (current.includes(option) ? current.filter((o) => o !== option) : [...current, option]))

  const confirm = () => onSubmit(options.filter((o) => picked.includes(o)))

  return (
    <div className="flex flex-col gap-2 pt-1">
      <div role="group" aria-label="Answer options" className="flex flex-wrap gap-2">
        {options.map((option) => {
          const on = selected.includes(option)
          return (
            <button
              key={option}
              type="button"
              aria-pressed={on}
              disabled={locked}
              onClick={() => (multiple ? toggle(option) : onSubmit([option]))}
              className="t-ui min-h-9 rounded-[3px] border px-[1.5ch] text-left [overflow-wrap:anywhere] hover:bg-[var(--raise)] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)] disabled:cursor-not-allowed disabled:opacity-55"
              style={{
                color: on ? 'var(--label)' : 'var(--label-2)',
                background: on ? 'var(--raise)' : undefined,
                borderColor: on ? 'var(--accent)' : 'var(--label-3)',
                fontWeight: on ? 600 : 400,
              }}
            >
              {option}
            </button>
          )
        })}
      </div>
      {multiple && (
        <div>
          <button
            type="button"
            onClick={confirm}
            disabled={locked || picked.length === 0}
            className="key t-small min-h-8 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--accent)] disabled:cursor-not-allowed disabled:opacity-55"
          >
            Confirm
          </button>
        </div>
      )}
      {sent && (
        <p role="status" className="t-small m-0" style={{ color: 'var(--label-2)' }}>
          Sent: {sent.join(', ')}
        </p>
      )}
    </div>
  )
}
