# Build-6182 challenge test vectors

`challenges-6182.tsv` contains 1,280 synthetic programs and expected 64-bit
arithmetic outputs for the build-6182 challenge interpreter. It contains no
account credentials, broker captures, executable code or host metadata. Only
the conformance test reads this file; the runtime computes answers directly
from each incoming program.

Coverage includes all 256 instruction selectors for both interpreters, 256
complete programs with mixed literal/accumulator operands and optional halts,
and all 256 footer operand selectors on each side of the tag-35 footer.

Version 3 means tag 35; version 4 means tag 28. Seeds and results are
hexadecimal `u64` values. Programs are little-endian input bytes.
