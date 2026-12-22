---
name: Bug report
about: Something in Anvil behaves wrongly
title: ""
labels: bug
assignees: ""
---

**Component**
Which part of Anvil: the workbench, `nitpickd`, an analyzer (failsafe,
Z3 proofs, `limit<Rules>`), the VS Code extension, the Neovim package,
`npkfmt`, `npkdb`, the docs bundle, or other.

**Version**
The Anvil version (`nitpickd --version`, or the release name) or the
commit you built from.

**Environment**
Operating system and version; how Anvil was installed or built.

**What happened**
What Anvil did. Quote the exact error message or output where there
is one.

**What you expected**
What it should have done instead.

**Reproduction**
The smallest steps, and the smallest `.npk` file where one is
involved, that make it happen:

```nitpick
<!-- the smallest file that reproduces it, if any -->
```

**Anything else**
Logs (`nitpickd --doctor` output is often useful), screenshots, or
context that does not fit above.
