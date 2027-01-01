import { Moon, Sun, SunMoon } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { chooseTheme, useThemeChoice, type ThemeChoice } from '@/lib/theme';

const CHOICES: { value: ThemeChoice; label: string; icon: typeof Sun }[] = [
  { value: null, label: 'Same as this device', icon: SunMoon },
  { value: 'light', label: 'Light', icon: Sun },
  { value: 'dark', label: 'Dark', icon: Moon },
];

/** Light, dark, or whatever the device uses. The choice is kept in this browser. */
export function ThemePicker() {
  const choice = useThemeChoice();
  const { icon: Icon } = CHOICES.find(({ value }) => value === choice)!;
  return (
    <Popover>
      <PopoverTrigger asChild>
        <Button variant="ghost" size="icon" className="size-11" aria-label="Light or dark">
          <Icon className="size-5" aria-hidden />
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" aria-label="Light or dark" className="p-2">
        <fieldset>
          <legend className="sr-only">Colors of the page</legend>
          {CHOICES.map(({ value, label, icon: ChoiceIcon }) => (
            <label
              key={label}
              className="flex min-h-11 cursor-pointer items-center gap-3 rounded-md px-3 py-2 has-checked:bg-accent has-focus-visible:outline-3 has-focus-visible:outline-ring"
            >
              <input
                type="radio"
                name="skyjo-theme"
                className="size-5 accent-primary outline-none"
                checked={value === choice}
                onChange={() => chooseTheme(value)}
              />
              <ChoiceIcon className="size-5" aria-hidden />
              {label}
            </label>
          ))}
        </fieldset>
      </PopoverContent>
    </Popover>
  );
}
