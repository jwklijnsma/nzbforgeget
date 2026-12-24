# Security policy

## Reporting a vulnerability

Please do not open a public issue for a security problem.

Report it privately through GitHub: **Security → Report a vulnerability**
(<https://github.com/jwklijnsma/nzbforgeget/security/advisories/new>).

Include what you found, how to reproduce it and which version or commit you tested.
You can expect a first reply within a few days. A fix is released as soon as it is ready
and you are credited in the release notes unless you prefer otherwise.

## Supported versions

Only the latest release (and the `main` branch) receives security fixes.

## What is covered

See [docs/security.md](docs/security.md) for what nzbforgeget protects and what it leaves to you. It is meant
to run on a trusted network or behind a reverse proxy that does TLS and rate limiting; do not expose
port 6789 to the internet directly.
