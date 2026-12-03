# Security Policy

## Reporting a Vulnerability

Please **do not** report security vulnerabilities through public GitHub issues.

Because Weft includes a language parser, layout/rendering pipelines, and future asset decoders and native FFI boundaries, memory safety or untrusted-input bugs (e.g., denial-of-service panics, parser infinite loops, or unsafe FFI issues) should be reported privately to the maintainers:

- Use GitHub's **Private Vulnerability Reporting** feature on this repository once enabled, or contact the repository maintainers directly with reproduction steps, affected crate/version, and impact assessment.

## Threat Model

The current trust boundaries, resource budgets and known gaps are described in [docs/threat-model.md](docs/threat-model.md).

## Scope & Supported Versions

Weft is currently in early experimental development (`0.1.x`, pre-1.0). Security fixes are applied to the `main` branch.
