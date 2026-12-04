# Security policy

## Reporting a vulnerability

Please do not open a public issue for a security problem. Report it privately through GitHub:
on the repository page open **Security → Report a vulnerability**
(<https://github.com/kutup-project/kutup-home-crawl/security/advisories/new>). This opens a private
advisory that only the maintainer can see.

Useful in a report: the version or commit, the configuration that matters (without secrets), and
the steps or the request that show the problem.

## Scope

kutup-crawl fetches URLs chosen by its clients and by the pages it reads. Of particular interest:

- ways to make it contact an address that is not public (bypasses of the address checks in
  `src/guard.rs`, in plain downloads or in the browser), other than the limits already described
  under "Address checks" in the README;
- ways around the API key check;
- ways for a page or a PDF to make the service read or write local files or run commands.

Only the latest commit on the main branch is supported; there are no maintained older versions.
