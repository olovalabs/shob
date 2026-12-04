# SignPath setup

In the `shob [OSS]` SignPath organization, use the existing `shob` project:

1. Authorize `olovalabs/shob` in the GitHub Actions trusted build system and connect it to the project. Keep the old repository's setup separate if it is still used.
2. Add `windows-exe.xml` and `windows-msi.xml` as artifact configurations with slugs `windows-exe` and `windows-msi`. Enable both for `release-signing` with the SignPath Foundation release certificate and manual approval.
3. Set `SIGNPATH_API_TOKEN` as an Actions secret in `olovalabs/shob` using a SignPath CI user token authorized to submit for that policy. Never put the token in a workflow or the repository.

Tagged releases request signing for the x64 and ARM64 executables and then for the x64 MSI. Approve the requests in SignPath. A missing, rejected, or invalid signature stops publication of the affected Windows assets; untagged smoke builds do not request signing.
