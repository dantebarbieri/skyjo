import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { Invite } from '../invite';

const LINK = 'http://localhost:3000/skyjo/rooms/ABC234';
const writeText = vi.fn<(text: string) => Promise<void>>();

describe('Invite', () => {
  beforeEach(() => {
    writeText.mockReset().mockResolvedValue();
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    vi.stubGlobal('matchMedia', () => ({ matches: true }));
  });
  afterEach(() => vi.unstubAllGlobals());

  it('says that the code or the link was copied', async () => {
    render(<Invite roomCode="ABC234" />);
    fireEvent.click(screen.getByRole('button', { name: 'Copy code' }));
    expect(await screen.findByRole('button', { name: 'Copied' })).toBeInTheDocument();
    expect(screen.getByRole('status')).toHaveTextContent('The code is copied.');
    fireEvent.click(screen.getByRole('button', { name: 'Copy link' }));
    expect(await screen.findByText('The link is copied.')).toBeInTheDocument();
    expect(writeText.mock.calls.map(([text]) => text.replace(/^https?:\/\/[^/]+/, ''))).toEqual(['ABC234', LINK.replace(/^https?:\/\/[^/]+/, '')]);
  });

  it('shows the link when the browser does not copy', async () => {
    writeText.mockRejectedValue(new Error('no'));
    render(<Invite roomCode="ABC234" />);
    fireEvent.click(screen.getByRole('button', { name: 'Copy link' }));
    expect((await screen.findByLabelText<HTMLInputElement>('Link to this room')).value).toMatch(/\/skyjo\/rooms\/ABC234$/);
    expect(screen.queryByRole('button', { name: 'Copied' })).not.toBeInTheDocument();
  });

  it('offers the share sheet of a phone', () => {
    const share = vi.fn(() => Promise.resolve());
    vi.stubGlobal('navigator', { clipboard: { writeText }, share });
    render(<Invite roomCode="ABC234" />);
    fireEvent.click(screen.getByRole('button', { name: 'Send an invite' }));
    expect(share).toHaveBeenCalledWith({ title: 'Play Skyjo with me', url: expect.stringMatching(/\/rooms\/ABC234$/) });
  });
});
