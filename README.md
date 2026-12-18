# Kaien plugins

This distribution branch packages the [canonical Dengel source](https://git.dengel.dev/dengel/kaien)
for Claude Code and Codex. Both bundles contain the same [Kaien skill](https://github.com/dengel-dev/kaien/blob/ce5f09b43e4163aa0b82ce61e2ab160cf774281b/skills/kaien/SKILL.md).
Install one copy per client. Skip the plugin if you already installed the standalone skill.

## Claude Code

```sh
claude plugin marketplace add dengel-dev/kaien#kaien-plugins
claude plugin install kaien@dengel-plugins
```

## Codex

```sh
codex plugin marketplace add dengel-dev/kaien@kaien-plugins
codex plugin add kaien@dengel-plugins
```

Open a new session in an app repository and ask Kaien for an offline deployment plan.
See the [Claude Code](plugins/claude) and [Codex](plugins/codex) guides for permissions and examples.
Report problems in [GitHub Issues](https://github.com/dengel-dev/kaien/issues).
