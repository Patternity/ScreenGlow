# Evidence for the final BlueZ ownership and discovery corrections

| File | Content |
| --- | --- |
| `before-fix.txt` | both regression tests failing on the production code of the reviewed revision |
| `baseline.txt` | the corrected revision the patches apply to |
| `mutations.tsv`, `patches/`, `logs/`, `summary.tsv` | mutations in the format of [the first set](../mutations/README.md) |
| `tests.txt` | results of all checks on the corrected revision |

```sh
cargo fetch --locked
MUTATION_SET=docs/results/driver-architecture/final-fix \
    docs/results/driver-architecture/mutations/run.sh /some/empty/directory
```

The three `reviewed-rule-*` patches and `identity-cleared-by-search` restore the rules of the reviewed
revision. In the first run `late-connection-kept` survived: it named a test in which the lamp connects before
the release starts, so the first `Disconnect` already ends the connection. It now names the test in which the
lamp connects while the release waits. The logs are from the complete run afterwards.
