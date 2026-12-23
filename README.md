# ignorarium

Open research for anyone. A person with an idea and an ordinary computer should be able
to run an experiment that meets publication standards, publish all of it, and let anyone
else replay it from one hash.

ignorarium checks an experiment plan before it runs. Rigor comes from rules the tool
enforces, not from advice. If a check fails, the run does not start.

```
ignorarium --version
```

Status: v0 in development.

Works today: check a plan, register it, run it, verify its records, and write a report
with a card. `ignorarium guide` prints the steps in order.

For scripts: the exit codes are in [docs/exit-codes.md](docs/exit-codes.md), and the schemas of the `--json` outputs are in [docs/schemas](docs/schemas/README.md).

Planned: bundle, publish and replay.
[#89](https://github.com/Phlares/ignoramus/issues/89) tracks them.

To cite ignorarium, use [CITATION.cff](CITATION.cff).

License: Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

Contributions: see [CONTRIBUTING.md](CONTRIBUTING.md). PRs are invite-only for now.

## Supported systems

| System | Level 0 | Level 1 | Level 2 |
|---|---|---|---|
| Linux with KVM (Ubuntu 26.04, x86-64) | ran (2026-12-23, [`62bde6e`](https://github.com/Phlares/ignoramus/commit/62bde6e7504edaf2d5d9478f8b52fefe88252883)) | ran (2026-12-23, [`62bde6e`](https://github.com/Phlares/ignoramus/commit/62bde6e7504edaf2d5d9478f8b52fefe88252883)) | ran (2026-12-23, [`62bde6e`](https://github.com/Phlares/ignoramus/commit/62bde6e7504edaf2d5d9478f8b52fefe88252883)) |
| WSL2 (Ubuntu 24.04, x86-64) | ran (2026-12-23, [`62bde6e`](https://github.com/Phlares/ignoramus/commit/62bde6e7504edaf2d5d9478f8b52fefe88252883)) | ran (2026-12-23, [`62bde6e`](https://github.com/Phlares/ignoramus/commit/62bde6e7504edaf2d5d9478f8b52fefe88252883)) | ran (2026-12-23, [`62bde6e`](https://github.com/Phlares/ignoramus/commit/62bde6e7504edaf2d5d9478f8b52fefe88252883)) |
| Linux without KVM | not tested | not tested | cannot run: needs KVM |

`ran` means that the [litmus](examples/litmus/README.md), a small study with known answers, gave the expected verdicts there. The level 2 runs used the image `busybox@sha256:a46257e06c82ad85242d0d38077d0a52d9896389ca60a1a59d3463db586e5fa4`.

Levels 0 and 1 need Linux on x86-64 or aarch64. Level 2 needs x86-64, because the pinned guest kernel is an x86-64 build. aarch64 is not tested. Before levels 1 and 2, run `ignorarium probe`: until then the box runs level 0 only.

- Level 0 runs each row as a plain process and needs nothing beyond that.
- Level 1 runs each row in a sandbox. It needs Linux 5.11 or later and bubblewrap 0.8 or later, and the host must let bubblewrap start a sandbox. On WSL2, no enabled handler whose name starts with `WSLInterop` may have the `F` flag.
- Level 2 runs each row in its own virtual machine. It needs read and write access to `/dev/kvm`, `mkfs.ext4` and `debugfs`, the pinned Cloud Hypervisor and guest kernel, a static build of the guest agent, and an environment image. See [the guest's README](crates/ignorarium-guest/README.md#host-requirements).

The box uses Linux system calls, so macOS, and Windows without WSL, are not supported.
