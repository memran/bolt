# Bolt Refactor TODO

## Stage 1
- [x] Align the runtime bootstrap with both legacy `app/routes.lua` and preferred `routes/web.lua` + `routes/api.lua`.
- [x] Update `bolt new` to scaffold the preferred project layout.
- [x] Add a repo-level TODO so the remaining refactor steps are explicit.
- [x] Update the hello-world example to match the preferred layout.

## Stage 2
- [x] Normalize the Lua API surface around `Route`, `DB`, `Cache`, `View`, and compatibility aliases.
- [x] Introduce a cleaner Rust route registry contract for route metadata and CLI output.

## Stage 3
- [x] Tighten the request/response bridge and response helper behavior.
- [x] Add focused tests for route matching, request helpers, and response conversion.

## Stage 4
- [x] Add or update example app docs and README sections to reflect the new structure.
- [x] Run the full formatting, linting, and test pass after the refactor settles.
