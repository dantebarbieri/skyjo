import { describe, expect, it } from 'vitest';
import { matchRoomPath } from '../find-match';

describe('matchRoomPath', () => {
  it('maps room links of this game to the room page', () => {
    expect(matchRoomPath(`${window.location.origin}/skyjo/rooms/ABC123`)).toBe('/rooms/ABC123');
    expect(matchRoomPath('/skyjo/rooms/ABC_1-3')).toBe('/rooms/ABC_1-3');
  });

  it('leaves other origins and paths alone', () => {
    expect(matchRoomPath('https://other.example/skyjo/rooms/ABC123')).toBeNull();
    expect(matchRoomPath(`${window.location.origin}/skyjo/play/online`)).toBeNull();
    expect(matchRoomPath(`${window.location.origin}/skyjo/rooms/ABC/extra`)).toBeNull();
    expect(matchRoomPath(`${window.location.origin}/rooms/ABC123`)).toBeNull();
    expect(matchRoomPath('/sorry/rooms/ABC123')).toBeNull();
  });
});
