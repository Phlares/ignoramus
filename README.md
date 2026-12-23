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
