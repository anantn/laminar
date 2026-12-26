# Contributing

Bug reports, fixes and ideas are welcome.

- **Say what you plan first** when a change is larger than a fix, or changes the protocol, the engine or a screen. An [issue](https://github.com/anantn/laminar/issues) is enough. It saves you work that may not fit.
- **Show that it works.** Add a test that fails without your change, or say what you ran, on which computers, and what came out. A fix for something that felt slow or rough needs numbers from before and after, from the [performance check](tests/perf/README.md), the [harness](docs/harness.md) or a session.
- **Run the tests** in [Building Laminar](docs/build.md#test-your-change) that cover what you changed. GitHub runs most of them again for your pull request, and compares its performance with main's. A red mark there is a question to you, and only a test that fails stands in the way.
- **Keep old and new versions working together.** Both sides of a connection are rarely updated at once. New messages need a capability, as described in the [protocol](docs/protocol.md).
- **Don't copy code from other streaming programs.** Several are under the GPL, which doesn't fit Laminar's licence. What you take from anywhere else goes into [THIRD-PARTY.md](THIRD-PARTY.md) with its licence.
- **Leave private things out** of tests, logs and pictures: names, addresses, keys, screens.

Changes made with an AI agent are welcome under the same rules. You answer for them, so try them yourself and say what you tried. [AGENTS.md](AGENTS.md) is written for the agent.

What you contribute is under the [Apache License 2.0](LICENSE), like the rest. Security problems go [here](SECURITY.md) instead.
