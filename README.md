# Gigaplay for PC

Streams games from your PC to [Gigaplay](https://gigaplay.app) in your Tesla, using [Sunshine](https://github.com/LizardByte/Sunshine).

Download it at [gigaplay.app/pc](https://gigaplay.app/pc).

## Build

Needs [rustup](https://rustup.rs) and MinGW-w64.

```sh
cd pc
GIGAPLAY_VERSION=0.0.0-dev cargo build --release --locked --target x86_64-pc-windows-gnu
```

The installer is built by the [build workflow](.github/workflows/build.yml) when a version tag like `v0.2.44` is pushed.

## License

Copyright (C) 2026 Lation Labs LLC. Licensed under [GPL-3.0-or-later](LICENSE).

Third-party credits and licenses are in [installer/THIRD-PARTY.txt](installer/THIRD-PARTY.txt).
