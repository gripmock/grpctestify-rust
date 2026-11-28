# Failure replay bundles

`run --failure-bundle-dir DIR` saves an artifact for each failed test:

```sh
grpctestify run tests/ --failure-bundle-dir artifacts/failures
grpctestify replay artifacts/failures/<bundle-id>
```

The CLI prints a repeat command after validating the bundle. A complete bundle is executed using
its saved scenario, effective timeout and retry settings, and captured descriptor set. Directory
`_setup` fixtures run before the failed scenario. Replay stops before making a request if the
manifest is incomplete, an artifact is missing or modified, or the recorded grpctestify version
differs. `--allow-version-drift` permits a different grpctestify version after the warning.

Bundles include a versioned `manifest.json`, sanitized scenario and fixture files, selected data
row when available, and content-addressed descriptors. Credential-like fields and authorization
values are redacted by default. Additional JSON Pointer redactions can be repeated:

```sh
grpctestify run tests/ --failure-bundle-dir artifacts/failures \
  --failure-bundle-redact '/scenario/REQUEST/customer_id' \
  --failure-bundle-redact '/fixtures/0/REQUEST/session_id'
```

Custom rules add to the default redaction policy. The manifest records affected paths, never
removed values. Process environment values are not copied. Supply required secrets and other
external inputs through the environment when replaying. Do not upload a bundle before reviewing
its manifest and files if the scenario contains sensitive data under field names the default
policy cannot recognize.

For GitHub Actions, upload the directory even when tests fail:

```yaml
- name: Run tests
  run: grpctestify run tests/ --failure-bundle-dir artifacts/failures

- name: Upload failure bundles
  if: always()
  uses: actions/upload-artifact@v4
  with:
    name: failure-bundles
    path: artifacts/failures/
    retention-days: 14
    if-no-files-found: ignore
```

Bundles with dataset rows, external address configuration, TLS prerequisites, or multiple
descriptor closures may be marked incomplete when exact replay inputs are not captured. Incomplete
bundles remain useful for inspecting the sanitized failure and its recorded inputs, but `replay`
will reject them before a network request.
