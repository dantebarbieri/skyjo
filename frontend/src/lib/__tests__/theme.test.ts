import { beforeEach, describe, expect, it, vi } from 'vitest';
import page from '../../../index.html?raw';

let deviceIsDark = false;
let deviceChanged = () => {};

async function start() {
  vi.resetModules();
  const theme = await import('@/lib/theme');
  theme.startTheme();
  return theme;
}
const isDark = () => document.documentElement.classList.contains('dark');

beforeEach(() => {
  localStorage.clear();
  deviceIsDark = false;
  document.documentElement.className = '';
  document.head.innerHTML = '<meta name="theme-color" content="">';
  vi.stubGlobal('matchMedia', () => ({
    get matches() { return deviceIsDark; },
    addEventListener: (_: string, listener: () => void) => { deviceChanged = listener; },
  }));
});

describe('theme', () => {
  it('follows the device until the player chooses', async () => {
    const { chooseTheme } = await start();
    expect(isDark()).toBe(false);
    deviceIsDark = true;
    deviceChanged();
    expect(isDark()).toBe(true);

    chooseTheme('light');
    expect(isDark()).toBe(false);
    deviceChanged();
    expect(isDark()).toBe(false);

    chooseTheme(null);
    expect(isDark()).toBe(true);
    expect(localStorage.getItem('skyjo-theme')).toBeNull();
  });

  it('remembers the choice and takes it over from another tab', async () => {
    (await start()).chooseTheme('dark');
    document.documentElement.className = '';
    await start();
    expect(isDark()).toBe(true);

    localStorage.setItem('skyjo-theme', 'light');
    window.dispatchEvent(new StorageEvent('storage', { key: 'skyjo-theme' }));
    expect(isDark()).toBe(false);
  });

  it('ignores a value it does not know', async () => {
    localStorage.setItem('skyjo-theme', 'plaid');
    await start();
    expect(isDark()).toBe(false);
  });

  it('is applied by the page itself before anything is painted, with the same colors', async () => {
    const script = /<script>([\s\S]*?)<\/script>/.exec(page)![1];
    for (const choice of ['light', 'dark', null] as const) {
      for (const device of [false, true]) {
        deviceIsDark = device;
        (await start()).chooseTheme(choice);
        const color = document.querySelector('meta')!.content;
        const dark = isDark();

        document.documentElement.className = '';
        document.querySelector('meta')!.content = /name="theme-color" content="([^"]+)"/.exec(page)![1];
        new Function(script)();
        expect(isDark()).toBe(dark);
        expect(document.querySelector('meta')!.content).toBe(color);
      }
    }
  });
});
