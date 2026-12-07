import { describe, it, expect, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { AnswerOptions } from './AnswerOptions'

const base = { options: ['Red', 'Green', 'Blue'], sent: null, disabled: false }

describe('AnswerOptions', () => {
  it('labels the group and renders a button per option', () => {
    render(<AnswerOptions {...base} multiple={false} onSubmit={vi.fn()} />)
    expect(screen.getByRole('group', { name: 'Answer options' })).toBeInTheDocument()
    expect(screen.getAllByRole('button')).toHaveLength(3)
  })

  it('submits one option immediately in single mode', async () => {
    const user = userEvent.setup()
    const onSubmit = vi.fn()
    render(<AnswerOptions {...base} multiple={false} onSubmit={onSubmit} />)
    await user.click(screen.getByRole('button', { name: 'Green' }))
    expect(onSubmit).toHaveBeenCalledWith(['Green'])
  })

  it('toggles in multiple mode and confirms in option order', async () => {
    const user = userEvent.setup()
    const onSubmit = vi.fn()
    render(<AnswerOptions {...base} multiple onSubmit={onSubmit} />)
    const confirm = screen.getByRole('button', { name: 'Confirm' })
    expect(confirm).toBeDisabled()
    await user.click(screen.getByRole('button', { name: 'Blue' }))
    await user.click(screen.getByRole('button', { name: 'Red' }))
    expect(screen.getByRole('button', { name: 'Blue' })).toHaveAttribute('aria-pressed', 'true')
    expect(onSubmit).not.toHaveBeenCalled()
    await user.click(confirm)
    expect(onSubmit).toHaveBeenCalledWith(['Red', 'Blue'])
  })

  it('unselects a toggled option', async () => {
    const user = userEvent.setup()
    render(<AnswerOptions {...base} multiple onSubmit={vi.fn()} />)
    await user.click(screen.getByRole('button', { name: 'Red' }))
    await user.click(screen.getByRole('button', { name: 'Red' }))
    expect(screen.getByRole('button', { name: 'Red' })).toHaveAttribute('aria-pressed', 'false')
    expect(screen.getByRole('button', { name: 'Confirm' })).toBeDisabled()
  })

  it('disables the options once sent and shows what was sent', () => {
    render(<AnswerOptions {...base} multiple={false} sent={['Green']} onSubmit={vi.fn()} />)
    for (const b of screen.getAllByRole('button')) expect(b).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Green' })).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByRole('status')).toHaveTextContent('Sent: Green')
  })

  it('is inert while answering is not allowed', async () => {
    const user = userEvent.setup()
    const onSubmit = vi.fn()
    render(<AnswerOptions {...base} multiple={false} disabled onSubmit={onSubmit} />)
    await user.click(screen.getByRole('button', { name: 'Red' }))
    expect(onSubmit).not.toHaveBeenCalled()
  })
})
