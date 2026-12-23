# Security policy

milim runs shell commands, edits files, and stores provider credentials on your machine, so security reports get priority.

## Reporting a vulnerability

Please report privately through [GitHub security advisories](https://github.com/bildhaus/milim/security/advisories/new). Do not open a public issue for something exploitable.

Include the milim version, your platform, the steps to reproduce, and what an attacker gains. Remove API keys, device keys, and private transcript content first.

## Supported versions

Fixes ship in the [latest release](https://github.com/bildhaus/milim/releases/latest). Older versions are not patched.

## In scope

- Running a command, writing a file, or reaching a host without the approval the current mode requires
- Escaping the selected workspace, sandbox, or preview boundary
- Reading stored credentials, device keys, or another account's data
- Reaching the local server or mobile control API without authorization
- Bypassing the outbound privacy gate for text milim sends
- Tampering with an update

## Known boundaries

These are documented behavior, not vulnerabilities:

- Account runtimes (Codex, Claude, OpenCode, Pi) read files with their own tools, which the privacy gate does not cover. See [privacy](docs/wiki/privacy.md).
- Open approval mode runs tools without asking.
- Windows builds are not Authenticode-signed; verify the published SHA-256 checksum.
