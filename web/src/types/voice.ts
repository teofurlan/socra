export interface VoiceOption {
  id: string
  label: string
}

export interface VoiceCatalog {
  voices: VoiceOption[]
  current: string | null
}

export const EMPTY_VOICE_CATALOG: VoiceCatalog = {
  voices: [],
  current: null,
}

export type VoicesMessage = {
  type: 'voices'
  voices: VoiceOption[]
  current: string
}

export type VoiceMessage = {
  type: 'voice'
  voice?: string
}

export type SpeakingSpeed = 'normal' | 'relaxed' | 'slow'

export const DEFAULT_SPEAKING_SPEED: SpeakingSpeed = 'normal'

export const SPEAKING_SPEEDS: readonly { id: SpeakingSpeed; name: string }[] = [
  { id: 'normal', name: 'Normal' },
  { id: 'relaxed', name: 'Relaxed' },
  { id: 'slow', name: 'Slow' },
]

export function isSpeakingSpeed(value: unknown): value is SpeakingSpeed {
  return value === 'normal' || value === 'relaxed' || value === 'slow'
}

export type SpeakingSpeedMessage = {
  type: 'speaking_speed'
  speed?: SpeakingSpeed
}

export type SpeakingSpeedStateMessage = {
  type: 'speaking_speed'
  speed: SpeakingSpeed
}
