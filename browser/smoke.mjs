import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

const wasm = await WebAssembly.compile(await readFile(process.argv[2]));
assert.deepEqual(WebAssembly.Module.imports(wasm), []);
const { clear, push, run, get } = (await WebAssembly.instantiate(wasm)).exports;
const encode = new TextEncoder();
const decode = new TextDecoder('utf-8', { fatal: true });
function preview(input) {
  clear();
  assert.equal(get(0), 0);
  for (const byte of encode.encode(input)) push(byte);
  const count = run();
  assert.equal(get(count), 0);
  return decode.decode(Uint8Array.from({ length: count }, (_, i) => get(i)));
}

const sample = "notes/outline.md\n.env.production\n.ssh/id_ed25519\nimages/Cover.jpg\nimages/cover.JPG";
const report = preview(sample);
assert.match(report, /Review lines\s+3/);
assert.match(report, /Line 2  environment configuration/);
assert.match(report, /Line 3  credential or key path/);
assert.match(report, /Line 5  matches line 4/);
assert.match(preview(''), /Paste/);
assert.match(preview('é'.repeat(8193)), /16,384/);
clear();
push(255);
assert.equal(run(), encode.encode('Input must be valid UTF-8.').length);
assert.equal(preview(sample), report);
console.log(report);
