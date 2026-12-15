# Mutation evidence

Each patch in `patches/` puts one defect into the driver architecture. For each of them, one named test must
fail in the predicted way. The predictions in `mutations.tsv` were written before the first run.
One patch, `bluez-lost-bus-is-released`, did not compile in that run and was not counted; its defect was then
written in a form that compiles, with the same prediction. The logs are from the complete run afterwards.

| File | Content |
| --- | --- |
| `baseline.txt` | the exact revision every patch applies to |
| `mutations.tsv` | name, test target, test, predicted failure (extended regular expression), meaning |
| `patches/NAME.patch` | the defect, as a patch against the baseline |
| `logs/NAME.log` | command, exit statuses and output of the last run |
| `summary.tsv` | name, exit status of the baseline test, of the mutant's build and of the mutant's test, verdict |
| `run.sh` | does all of this again |

```sh
cargo fetch --locked
docs/results/driver-architecture/mutations/run.sh /some/empty/directory          # all
docs/results/driver-architecture/mutations/run.sh /some/empty/directory NAME     # one; summary.tsv stays
```

The script works on an export of the baseline, never on the working tree. It needs about 4 GB.

A mutation counts as `detected` only if the test passes on the baseline, the mutant **compiles**, and the test
then fails with exit status 101 and the predicted message. Anything else has its own verdict: `survived`,
`did not compile`, `failed differently`, `baseline failed` or `other failure`.

All of this runs against simulated hardware and a simulated BlueZ service. It shows that the tests notice these
defects, not that a real light or the real BlueZ behaves like the simulation.
