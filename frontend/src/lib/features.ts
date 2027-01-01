import { useEffect, useState } from 'react';
import { API } from '@/lib/paths';

/** What is being removed, and can be turned on again on the server until then (`features.rs`). */
export interface Features {
  legacy_login: boolean;
  genetic_training: boolean;
  game_list: boolean;
}

export const NO_FEATURES: Features = { legacy_login: false, genetic_training: false, game_list: false };

/** Off also when the server does not answer: what replaced them needs no server. */
export async function loadFeatures(): Promise<Features> {
  try {
    const response = await fetch(`${API}/features`);
    return response.ok ? { ...NO_FEATURES, ...(await response.json()) } : NO_FEATURES;
  } catch {
    return NO_FEATURES;
  }
}

export function useFeature(name: keyof Features): boolean {
  const [on, setOn] = useState(false);
  useEffect(() => {
    let left = false;
    void loadFeatures().then((features) => {
      if (!left) setOn(features[name]);
    });
    return () => {
      left = true;
    };
  }, [name]);
  return on;
}
