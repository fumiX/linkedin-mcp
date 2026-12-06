# Security Policy

linkedin-mcp handles a LinkedIn access token with permission to post on your
behalf, so security reports are very welcome.

## Reporting a vulnerability

Please **do not open a public issue**. Report it privately via
[GitHub's private vulnerability reporting](https://github.com/fumiX/linkedin-mcp/security/advisories/new)
(repository → *Security* → *Report a vulnerability*).

Please include what is affected, steps to reproduce and the impact you expect.
We aim to acknowledge reports within a week and will keep you informed about
the fix.

## Supported versions

Only the latest version on `main` receives security fixes.

## Scope

Of particular interest:

- ways to publish or delete posts without the user's explicit confirmation
- leaks of the access token or client secret (logs, error messages, files)
- reading local files outside the configured `media_dirs`
- requests to hosts other than LinkedIn's
