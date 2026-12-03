# tpt-app-bim-wasm

WebAssembly bindings for tpt-app-bim. The browser loads this crate to run work that should not wait for
a round trip to the server. The first use is an IFC summary: the frontend shows a file's project name
and element count before the file is uploaded.

## What it provides

| Item | Purpose |
|------|---------|
| `summarize(text)` | Plain Rust function. Parses IFC text and returns a `Summary` with `project_name` and `element_count`. Returns `Err(String)` on failure. |
| `summarize_ifc(text)` | `#[wasm_bindgen]` export. Returns an `IfcSummary` or throws a `JsError`. |
| `IfcSummary` | JavaScript-facing class with read-only getters `projectName` and `elementCount`. |

The logic lives in plain functions, so `cargo test -p tpt-app-bim-wasm` runs natively. The
`wasm_bindgen` items are thin wrappers over those functions.

## Parsing

The crate uses [`tpt-c-ifc`](https://github.com/tpt-solutions/tpt-construction) for parsing and mapping.
The rules match the server's ingestion in `tpt-app-bim-api::ifc`. The mapping is copied rather than
shared, because the server's module depends on networking crates that must not reach the browser build.

## Building

The target is `wasm32-unknown-unknown`. The `wasm-bindgen` CLI must match the crate's `wasm-bindgen`
version exactly (the workspace pins `=0.2.126`).

```sh
rustup target add wasm32-unknown-unknown
./scripts/build-wasm.sh
```

The script runs a release build and then `wasm-bindgen` to generate the JavaScript glue. On Windows,
`scripts/check.ps1` runs the same build as one of its gates.

## Usage from JavaScript

```js
import init, { summarize_ifc } from "./wasm/tpt_app_bim_wasm.js";

await init();
const summary = summarize_ifc(await file.text());
console.log(summary.projectName, summary.elementCount);
summary.free();
```

Parse errors are thrown as exceptions. Catch them where a file is selected, so a bad file shows a message
and does not break the page.

## Size

The bundle should contain only what the client needs. Heavy `tpt-c-*` crates are kept out of this crate
unless they are used in the browser. Check the size of `tpt_app_bim_wasm_bg.wasm` after adding a
dependency ([spec.txt](../../spec.txt) §10).

## Dependencies

- `tpt-c-ifc` (pinned git revision of tpt-construction)
- `wasm-bindgen` (pinned `=0.2.126`)

## Testing

```sh
cargo test -p tpt-app-bim-wasm
```

The tests run natively. They cover a sample IFC file and rejection of non-IFC text.

## Licence

Dual-licensed under [MIT](../../LICENSE-MIT) or [Apache-2.0](../../LICENSE-APACHE), at your option.
