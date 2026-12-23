# TeslerKit

- Read `docs/SPEC.md` before changing behaviour. It records what testing taught us.
- The owner asked to be reminded about video patents (H.264, AAC) before a big launch. When work
  turns to launching, announcing, or version 1.0, bring up the open items in `docs/LAUNCH.md`,
  patents first. Never tick a box without the owner saying it is done.
- Check with `cargo test`, then `packaging/build-deb.sh`. On Fedora 44: `packaging/build-rpm.sh`. On Arch:
  `packaging/build-arch.sh`.
- To release: raise `version` in `Cargo.toml` and `pkgver` in `packaging/arch/PKGBUILD`, add an entry to `packaging/changelog`, and push the
  tag `v<version>`.
