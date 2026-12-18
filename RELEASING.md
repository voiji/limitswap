# Releasing workshift

[dist](https://github.com/axodotdev/cargo-dist) builds and publishes releases. The configuration is in `dist-workspace.toml`, and the workflow is in `.github/workflows/release.yml`.

## Release a version

1. Set the new version in `Cargo.toml`.
2. Add a `## <version>` section to `CHANGELOG.md`. dist uses it as the GitHub release notes.
3. Commit the change.
4. Push a tag with the same version:

```sh
git tag v0.4.0 && git push origin v0.4.0
```

The workflow then builds the four binaries and creates the GitHub release. It also updates the Homebrew formula and publishes the npm package.

To see the artifacts without publishing, run `dist build --artifacts=all`. The files go to `target/distrib/`.

## One-time setup

The `voiji/workshift` repository already has this setup. If you publish from a fork, do these steps once:

1. Create the GitHub repository and push this repository to it.
2. Create a tap repository named `<owner>/homebrew-tap`.
3. Add two repository secrets. `HOMEBREW_TAP_TOKEN` is a GitHub token that can push to the tap. `NPM_TOKEN` is an npm automation token that can publish the `workshift` package.
