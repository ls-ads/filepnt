// Run after cargo build --release --target wasm32-unknown-unknown.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const built = new URL("./target/wasm32-unknown-unknown/release/filepnt_terminal.wasm", import.meta.url);
const wasm = await WebAssembly.compile(await readFile(process.argv[2] ?? built));
assert.deepEqual(WebAssembly.Module.imports(wasm), []);
const { memory, reserve_input, render_frame, output_ptr } = new WebAssembly.Instance(wasm).exports;

function render(request) {
    const input = new TextEncoder().encode(JSON.stringify(request));
    const ptr = reserve_input(input.length);
    assert(ptr > 0);
    new Uint8Array(memory.buffer, ptr, input.length).set(input);
    const length = render_frame();
    const output = new Uint8Array(memory.buffer, output_ptr(), length);
    const response = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(output));
    assert(!response.error);
    if (response.quit) return "quit";
    assert.equal(response.effect, null);
    return response.runs.map(([, , text]) => text).join("\n");
}

const key = (key, mods = 0) => render({ key, mods });
const move = (sequence) => [...sequence].map((k) => key(k)).at(-1);

const init = {
    root: "Notes",
    files: [{ path: "café.md", bytes: 98 }, { path: ".env", bytes: 22 }],
    plans: [{ plan_id: 7, status: "ready", scheme: { preset: "by-year" } }],
};
const first = render({ init });
assert.match(first, /98 bytes · café\.md/);
assert.match(first, /\[sensitive\] \.env/);
move("/.env");
assert.match(key("Enter"), /22 bytes · \.env/);
assert.match(move("gt"), /by-year/);
assert.match(move("gt"), /browser/);
assert.match(move("2gt"), /café\.md/);
const files = Array.from({ length: 110 }, (_, i) => ({ path: "note-" + i, bytes: i }));
render({ update: { files } });
assert.match(key("G"), /109 bytes · note-109/);
assert.match(move("gg"), /0 bytes · note-0/);
assert.match(key("]"), /100 bytes · note-100/);
move(":52");
assert.match(key("Enter"), /51 bytes · note-51/);
assert.match(key("?"), /Ctrl-l/);
key("Escape");
key("Tab");
key("j");
key("Tab", 1);
key("l", 2);
assert.equal(key("q"), "quit");
assert.match(render({ init: {}, cols: 40, rows: 12 }), /filepnt/);
console.log("filepnt browser terminal passed");
