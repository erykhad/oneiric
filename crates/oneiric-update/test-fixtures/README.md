# Test fixtures: NOT release keys

`test-update-key.key` and `test-update-key.pub` are a minisign (Ed25519)
keypair generated for this crate's tests only. The secret key is committed on
purpose and has no password, so anyone can sign with it.

- Tests sign throwaway manifests with it and verify them with the public key.
- It must never be used to sign a release, and no non-test code may read it.
  Release builds trust only the key in `ONEIRIC_UPDATE_PUBLIC_KEY` at build
  time (see `docs/RELEASING.md`).
