# Security Policy

## Supported versions

Cookfile is pre-alpha. Until 1.0, only the latest commit on `main` (and the latest release, once releases exist) receives security fixes.

## Reporting a vulnerability

**Please do not open a public issue.**

Report vulnerabilities privately through GitHub: go to the repository's **Security** tab and choose **Report a vulnerability**. If that isn't possible, email **mail@ianhenry.dev**.

Please include:

- A description of the issue and its impact
- Steps to reproduce, or a proof of concept
- Affected version or commit

What to expect:

- Acknowledgment within 7 days
- An assessment and plan within 30 days
- Credit in the release notes, if you want it

## Scope notes

Areas we care most about: authentication and token handling, cross-household data access, the MCP endpoint, and injection through recipe content (Cooklang parsing and HTML rendering).
