import { describe, expect, it } from 'vitest';
import { matchRoomPath } from '../find-match';

describe('matchRoomPath', () => {
  it('maps a same-origin room link to the online play route', () => {
    expect(matchRoomPath(`${window.location.origin}/rooms/ABC123`)).toBe('/play/online/ABC123');
    expect(matchRoomPath('/rooms/ABC123')).toBe('/play/online/ABC123');
  });

  it('leaves other origins and paths alone', () => {
    expect(matchRoomPath('https://other.example/rooms/ABC123')).toBeNull();
    expect(matchRoomPath(`${window.location.origin}/play/online`)).toBeNull();
    expect(matchRoomPath(`${window.location.origin}/rooms/ABC/extra`)).toBeNull();
  });
});
