# zakura distroless packaging

Packaging of a distroless container image of [zakura](https://github.com/zakura-core/zakura)
release tags. Upstream code is never changed here.

- `upstream/main` and the `v*` tags are an unchanged mirror of upstream
  (`.github/workflows/mirror.yml`, hourly, fast-forward only; a moved tag fails the job; pushes with a write deploy key, secret `MIRROR_DEPLOY_KEY`, because GitHub refuses GITHUB_TOKEN pushes of workflow files).
- `main` holds only the packaging:
  - `Dockerfile.distroless`: takes `zakurad` from upstream's own `docker/Dockerfile`
    `release` stage at the tag (same toolchain, features, flags and cargo command as the
    published images) and the hash-pinned zcashd-compat executable prepared by upstream's
    `scripts/resolve-zcashd-compat-manifest.sh`, on a distroless glibc base
    (`gcr.io/distroless/cc-debian13`, pinned by digest). No shell, no package manager, no
    entrypoint script; runs as UID/GID 10001; entrypoint `zakurad`.
  - `probe/`: `zakura-probe`, a static Go binary (standard library only) for exec probes.
  - `.github/workflows/build.yml`: on a tag `distroless-v<version>[-r<N>]`, checks that the
    mirrored `v<version>` equals upstream's, builds, smoke-tests and pushes the image.

## Architectures

One image index per tag with `linux/amd64` and `linux/arm64`, each built on a native runner
(the per-architecture images are also tagged `<tag>-amd64` / `<tag>-arm64`). Each `zakurad`
must be byte-identical to upstream's published binary of the same architecture
(`zakuracore/zakura:zcashd-compat-<version>` on amd64, `zakuracore/zakura:<version>` on arm64,
since upstream has no arm64 zcashd-compat image), or the build fails. Upstream bundles
`zcashd` for x86_64 only, so the arm64 image has no `zcashd`: zcashd-compat mode works there
as long as zakurad does not manage zcashd (`zcashd_compat.manage_zcashd = false`, the default).

## Probe

```
zakura-probe live  [-rpc 127.0.0.1:8232] [-timeout 10s]
zakura-probe ready [-rpc 127.0.0.1:8232] [-timeout 5s] [-max-lag 5]
                   [-peers <dns name>] [-peer-port <port>] [-peer-timeout 3s]
```

- `live`: `getblockcount` returns a number.
- `ready`: `getblockchaininfo` has `blocks` and `headers`, and `headers - blocks <= max-lag`.
  With `-peers`, every IPv4 address of the name is asked for `getblockcount` in parallel
  (silent peers are ignored) and the node must be within `max-lag` of the best answer.
- Exit status 0 healthy, 1 unhealthy, 2 usage error; the reason goes to stdout.

Kubernetes example:

```yaml
livenessProbe:
  exec: {command: [zakura-probe, live, -rpc, "127.0.0.1:8232", -timeout, 10s]}
readinessProbe:
  exec: {command: [zakura-probe, ready, -rpc, "127.0.0.1:8232", -timeout, 5s, -max-lag, "5"]}
```

## Health sidecar

`health/` is `zakura-health`, a small Rust server with the same checks over HTTP, for an unmodified
zakura image that has no probe in it. It is one static binary on `gcr.io/distroless/static-debian13`.

- `GET /live`: `getblockcount` returns a number.
- `GET /ready`: `headers - blocks <= --max-lag` and, with `--peers <dns name>`, the node is within
  `--max-lag` of the best sibling. Siblings that do not answer are ignored.

Both return 200 or 503, with the reason in the body. Run it in the same pod, and put the `httpGet`
probes on the **zakura** container, with the port of the sidecar: Kubernetes restarts the container
that owns the failing probe.

`docker buildx build --tag zakura-health:local health` also runs the format check, clippy and the
unit tests; `health/smoke-test.sh zakura-health:local` checks the image.
A tag `health-v<version>` on `main` publishes it (`.github/workflows/health.yml`).

## Running

The image has no entrypoint script, so it does not fix volume ownership: give the state
volume to UID/GID 10001 (for example `securityContext.fsGroup: 10001`), and pass the config
explicitly: `zakurad -c /etc/zakura/zakura.toml`.

## Releasing a build

The mirror tags each new stable upstream release by itself: when GitHub's latest
release of zakura-core/zakura (no pre-release, no draft) is newer than every
`distroless-v*` build, it pushes `distroless-v<version>` on `main`, which starts
`build.yml`. Older releases are never tagged automatically. By hand:

```
git tag -s distroless-v1.10.0 -m "zakura 1.10.0 distroless" main
git push origin distroless-v1.10.0
```

A packaging-only change for an already built version gets the next `-r<N>` suffix
(`distroless-v1.10.0-r2`), since image tags are immutable; `-ci<N>` tags are test builds. An existing image tag is verified (same zakurad bytes) and not pushed again.

## License

The packaging files are MIT OR Apache-2.0, like upstream.
