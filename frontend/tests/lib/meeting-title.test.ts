import { expect, test } from 'bun:test';
import { defaultMeetingTitle } from '../../src/lib/meeting-title';

test('default meeting title uses local time in the backend format', () => {
  // Built from local components, so the expectation holds in any timezone (a UTC formatter would not).
  expect(defaultMeetingTitle(new Date(2025, 9, 3, 8, 25, 23))).toBe('Meeting 2025-10-03_08-25-23');
  expect(defaultMeetingTitle(new Date(2026, 0, 2, 23, 5, 9))).toBe('Meeting 2026-01-02_23-05-09');
});
