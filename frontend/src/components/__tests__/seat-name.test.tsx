import { it, expect, beforeEach } from 'vitest';
import { render, screen, fireEvent, act } from '@testing-library/react';
import { SeatName } from '../seat-name';

/** jsdom has no PointerEvent type; React reads these from a plain event. */
function pointer(type: string, target: Element, pointerType: string, movementX = 0) {
  const event = new MouseEvent(type, { bubbles: true });
  Object.defineProperties(event, { pointerType: { value: pointerType }, movementX: { value: movementX }, movementY: { value: 0 } });
  act(() => { target.dispatchEvent(event); });
}
const hover = (target: Element, pointerType: string) => {
  pointer('pointerover', target, pointerType);
  pointer('pointermove', target, pointerType, 1);
};
const badge = (name: string) => screen.getByRole('button', { name });
const bubble = () => screen.queryByRole('dialog');

let observed: IntersectionObserverCallback;
beforeEach(() => {
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  globalThis.IntersectionObserver = class {
    constructor(callback: IntersectionObserverCallback) { observed = callback; }
    observe() {}
    disconnect() {}
  } as unknown as typeof IntersectionObserver;
});

it('shows a badge only for bots', () => {
  const { container } = render(<><SeatName name="Ada" /><SeatName name="Mia" bot={{ strategy: 'Greedy' }} /></>);
  expect(screen.getAllByRole('button')).toHaveLength(1);
  expect(container.textContent).toBe('AdaMia Bot');
});

it('keeps names from older games', () => {
  render(<SeatName name="Bot (Greedy)" bot={{ strategy: 'Greedy' }} />);
  expect(screen.getByText('Bot (Greedy)')).toBeInTheDocument();
  expect(badge('Bot (Greedy) is a bot: Greedy')).toBeInTheDocument();
});

it('toggles on tap and ignores the touch hover before it', () => {
  render(<SeatName name="Mia" bot={{ strategy: 'Greedy' }} />);
  const button = badge('Mia is a bot: Greedy');
  hover(button, 'touch');
  expect(bubble()).toBeNull();
  fireEvent.click(button);
  expect(button).toHaveAttribute('aria-expanded', 'true');
  expect(button).toHaveAccessibleDescription(/^Greedy Takes known-good cards/);
  fireEvent.click(button);
  expect(bubble()).toBeNull();
  expect(button).toHaveAttribute('aria-expanded', 'false');
});

it('opens on mouse hover, and a click then keeps it open', () => {
  render(<SeatName name="Mia" bot={{ strategy: 'Greedy' }} />);
  const button = badge('Mia is a bot: Greedy');
  hover(button, 'mouse');
  expect(bubble()).not.toBeNull();
  fireEvent.click(button);
  expect(bubble()).not.toBeNull();
  fireEvent.click(button);
  expect(bubble()).toBeNull();
});

it('stays closed under a still mouse, and after a click closes it until the mouse leaves', () => {
  render(<SeatName name="Mia" bot={{ strategy: 'Greedy' }} />);
  const button = badge('Mia is a bot: Greedy');
  pointer('pointerover', button, 'mouse');
  pointer('pointermove', button, 'mouse');
  expect(bubble()).toBeNull();
  fireEvent.click(button);
  fireEvent.click(button);
  pointer('pointermove', button, 'mouse', 1);
  expect(bubble()).toBeNull();
  pointer('pointerout', button, 'mouse');
  hover(button, 'mouse');
  expect(bubble()).not.toBeNull();
});

it('closes on Escape, when another opens, and when the badge leaves the screen', () => {
  render(<><SeatName name="Mia" bot={{ strategy: 'Greedy' }} /><SeatName name="Leo" bot={{ strategy: 'Random' }} /></>);
  fireEvent.click(badge('Mia is a bot: Greedy'));
  hover(badge('Leo is a bot: Random'), 'mouse');
  expect(screen.getAllByRole('dialog')).toHaveLength(1);
  expect(bubble()).toHaveTextContent('Random');
  fireEvent.keyDown(document, { key: 'Escape' });
  expect(bubble()).toBeNull();
  fireEvent.click(badge('Leo is a bot: Random'));
  act(() => observed([{ isIntersecting: false } as IntersectionObserverEntry], {} as IntersectionObserver));
  expect(bubble()).toBeNull();
});

it('closes when the player scrolls, but not when the page scrolls itself', () => {
  render(<SeatName name="Mia" bot={{ strategy: 'Greedy' }} />);
  fireEvent.click(badge('Mia is a bot: Greedy'));
  fireEvent.scroll(window);
  expect(bubble()).not.toBeNull();
  fireEvent.touchMove(window);
  fireEvent.scroll(window);
  expect(bubble()).toBeNull();
});

it('says who a stand-in plays for', () => {
  const { rerender } = render(<SeatName name="Ada" bot={{ strategy: 'Random', standIn: true }} live />);
  fireEvent.click(badge('Ada is a bot: Random'));
  expect(bubble()).toHaveTextContent('Playing for Ada while they are away.');
  rerender(<SeatName name="Ada (Bot)" bot={{ strategy: 'Random' }} />);
  expect(bubble()).toHaveTextContent('Playing for Ada, who left.');
});
