# ADR-0010: Frontend tooling is plain JavaScript on Vite 7 and solid-js/h

Status: Accepted

## Context
Spec §9 names TypeScript, Vite and SolidJS. The project rule is no Apache-2.0-only
dependencies, which covers npm packages too. Checking the lockfile against that rule
found three problems:
- TypeScript is Apache-2.0 only.
- Vite 8 makes `lightningcss` (MPL-2.0, banned by the spec) a regular dependency.
- `vite-plugin-solid` pulls in Babel, and through browserslist, `caniuse-lite` (CC-BY-4.0, not allowed).

## Decision
- **JavaScript with JSDoc**, not TypeScript. JSDoc types are checked by editors without the TypeScript compiler.
- **Vite 7.3.8.** Its only runtime dependencies are MIT (esbuild, rollup, postcss, and others). `lightningcss` is an optional peer, so it is not installed.
- **solid-js 1.9.19 with `solid-js/h`** in function-call form, `h(tag, props, ...children)`. This needs no compiler, so there is no Babel and no `caniuse-lite`.
- Pinned exact versions. The cutoff is "at least two weeks old": vite 8.3.8 and 8.4.0 were rejected, and solid 2.x was too new.
- All packages in `package-lock.json` were checked. Installed packages are MIT, ISC or BSD-3-Clause. Platform binaries are MIT.

## Consequences
- The tagged-template form of `solid-js/h` does not work with native template literals. It shifts the frozen strings array, which throws. Components use the function-call form.
- Attributes given as functions are reactive. Plain values are read once, so every dynamic binding must be a function.
- Re-check the lockfile licenses on each dependency change. This was done by hand and is not yet automated.
