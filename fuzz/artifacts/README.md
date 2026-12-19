Minimized crashing inputs are stored here (one file per bug), with a
regression test added for each. Reproduce with:
  fuzz-smoke --target <name> --input fuzz/artifacts/<file>
  cargo +nightly fuzz run <name> fuzz/artifacts/<file>   # Linux
As of Phase 52 this directory is empty: no crash was found.
