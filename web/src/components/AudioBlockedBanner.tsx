import React from 'react'
import { Volume2 } from 'lucide-react'

export interface AudioBlockedBannerProps {
  onEnable: () => void
}

/** Shown when the browser suspends Web Audio until a user gesture occurs. */
export const AudioBlockedBanner: React.FC<AudioBlockedBannerProps> = ({ onEnable }) => (
  <div
    role="alert"
    data-testid="audio-blocked-banner"
    className="t-small flex w-full max-w-[72ch] flex-wrap items-center justify-between gap-2 [overflow-wrap:anywhere]"
    style={{ color: 'var(--warn)' }}
  >
    <span className="flex min-w-0 items-center gap-2">
      <Volume2 aria-hidden="true" className="h-3.5 w-3.5 shrink-0" strokeWidth={2} />
      <span>Sound is blocked by the browser until you interact with the page.</span>
    </span>
    <button
      type="button"
      data-testid="enable-audio-button"
      onClick={onEnable}
      className="key t-small min-h-8 shrink-0"
    >
      Enable sound
    </button>
  </div>
)
