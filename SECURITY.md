# Security policy

gpu-mon runs a small web server on your PC. Its defences are described in the README's
Security section and in `docs/FMEA.md`.

## Supported versions

Only the latest commit on `main` is supported; there are no releases yet.

## Reporting a vulnerability

Please report privately, not in a public issue: on GitHub, open the repository's
**Security** tab and choose **Report a vulnerability**. Include what you did, what
happened, and the Windows and driver versions. You should get a first answer within a
week.

Things that are in scope: anything that lets a web page, another website or a remote
machine read the dashboard's data or act on it; injection through process or GPU names;
the program loading code it should not. Out of scope: other programs or users on the same
PC reading the dashboard (it has no login by design; see `docs/FMEA.md`, item 23).
