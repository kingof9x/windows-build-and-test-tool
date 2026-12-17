# PR Test Tool

A desktop app (Windows first, Linux later) for testing GitHub pull requests on your own machine:

- see your repos, their open pull requests and branches
- download, build and test a pull request locally
- install the dev tools a project needs, and remove them again when you're done
- merge from the app once it passes, optionally telling GitHub to skip its own build

All building happens on this workstation. GitHub Actions is turned off for this repo.

## Run it

```
npm install
npm run tauri dev
```

## Check it

```
npm run check
cd src-tauri
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Built with Tauri (Rust core, Svelte UI).

## License

MIT. See [LICENSE](LICENSE).
