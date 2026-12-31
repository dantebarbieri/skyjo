import { it, expect } from 'vitest';
import { render } from '@testing-library/react';
import { SeatName } from '../seat-name';

const text = (name: string, bot?: string | null) =>
  render(<SeatName name={name} bot={bot} />).container.textContent;

it('shows the bot type after the name', () => {
  expect(text('Mia', 'Greedy')).toBe('Mia · bot, Greedy');
  expect(text('Ada', null)).toBe('Ada');
});

it('does not repeat the type in names from older games', () => {
  expect(text('Bot (Greedy)', 'Greedy')).toBe('Bot (Greedy)');
});
