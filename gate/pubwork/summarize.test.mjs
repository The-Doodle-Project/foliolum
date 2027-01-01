import { test } from 'node:test';
import assert from 'node:assert/strict';
import { summarize } from './summarize.mjs';

const rect = (x, y, w, h, color = '#ffffff') => ({ type: 'shape', x, y, w, h, fill: { type: 'solid', color } });
const tiles = (n) => Array.from({ length: n }, (_, i) => ({ type: 'image', x: 10 + i, y: 10, w: 24, h: 24 }));
// A 200 x 100 frame at (10, 10) with a 24 pt border: top, right, bottom, left.
const strips = () => [rect(10, 10, 200, 24), rect(186, 10, 24, 100), rect(10, 86, 200, 24), rect(10, 10, 24, 100)];
const count = (items) => summarize({ w: 600, h: 800, items }).shape;

test('the white strips behind BorderArt tiles are not shapes', () => {
  assert.equal(count([{ items: [...strips(), ...tiles(8)] }]), 0);
});

test('the same four rectangles without tiles are shapes', () => {
  assert.equal(count([{ items: strips() }]), 4);
});

test('coloured strips, or strips that form no frame, are shapes', () => {
  const coloured = strips().map((s) => ({ ...s, fill: { type: 'solid', color: '#666666' } }));
  assert.equal(count([{ items: [...coloured, ...tiles(8)] }]), 4);
  const stacked = [0, 30, 60, 90].map((y) => rect(10, y, 200, 24));
  assert.equal(count([{ items: [...stacked, ...tiles(8)] }]), 4);
});

test("the frame's own fill, grouped with the border, is still a shape", () => {
  assert.equal(count([{ items: [rect(34, 34, 152, 52, '#d7e1cc'), ...strips(), ...tiles(8)] }]), 1);
});
