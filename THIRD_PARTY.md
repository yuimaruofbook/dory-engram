# Third-party software

This repository contains or adapts the work below. All of it is under the MIT License,
whose text is in [LICENSE](LICENSE); the copyright lines are:

| Part | Source | Copyright |
|---|---|---|
| `app/src/memory.rs` (port of the fitting and lookup code) | [Engramer](https://github.com/Summer110622/Engramer) | Copyright (c) 2026 Okamoto hiroki |
| `AGENT.md` (working rules) | [Ponytail](https://github.com/DietrichGebert/ponytail) | Copyright (c) 2026 DietrichGebert |
| `skills/ui-ux-pro-max` | [ui-ux-pro-max-skill](https://github.com/nextlevelbuilder/ui-ux-pro-max-skill) at `ff766af` | Copyright (c) 2024 Next Level Builder |
| the other folders in `skills/` | [ECC](https://github.com/affaan-m/ECC) at `88e768f` | Copyright (c) 2026 Affaan Mustafa |

Not in this repository, but needed or included in a packaged build:

- `bin/`: DLLs built from a [llama.cpp](https://github.com/ggml-org/llama.cpp) fork (MIT, Copyright (c) 2023-2026 The ggml authors).
- `Dory.exe`: the Rust crates listed in `app/Cargo.lock`, under their own licences.
- The Dory2.0 model: download it from NVIDIA and follow the licence on its model page.
- [Obscura](https://github.com/h4ckf0r0day/obscura) (Apache-2.0): installed separately.
