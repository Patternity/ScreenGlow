#!/usr/bin/env bash
# Runs every mutation against the baseline revision and records what happened.
#
# usage: run.sh WORK_DIRECTORY [NAME...]
#
# Needs the dependencies in cargo's cache (`cargo fetch --locked`) and about 4 GB in the work
# directory, which must be empty or left from an earlier run. The repository is only read,
# except for logs/ and summary.tsv of the set. The set is the directory of this script, or
# MUTATION_SET if given.
#
# A mutation counts as detected only if
#   1. its test passes on the unmodified baseline,
#   2. the mutant compiles,
#   3. the test ends with exit status 101, is listed as FAILED, and
#   4. its output matches the failure that mutations.tsv predicts.
set -euo pipefail
here=$(cd "${MUTATION_SET:-$(dirname "$0")}" && pwd)
work=$(mkdir -p "$1" && cd "$1" && pwd)
shift
baseline=$(cat "$here/baseline.txt")
source="$work/source"
export CARGO_TARGET_DIR="$work/target" CARGO_INCREMENTAL=0 CARGO_TERM_COLOR=never

rm -rf "$source" "$work/pristine"
mkdir -p "$source" "$here/logs"
root=$(git -C "$here" rev-parse --show-toplevel)
git -C "$root" archive --format=tar "$baseline" | tar -x -C "$source"
# Files get the current time, so cargo never mistakes them for older ones it has built.
find "$source" -type f -exec touch {} +
cp -a "$source" "$work/pristine"

clean() { sed -e "s#$work#WORK#g" -e "s#$HOME#~#g"; }
# Some mutants repeat the same panic thousands of times.
shorten() { awk 'NR <= 60 { print; next } { last[NR % 20] = $0 } END { if (NR > 80) print "[... " NR - 80 " lines left out ...]"; for (i = (NR > 80 ? NR - 19 : 61); i <= NR; i++) print last[i % 20] }'; }
command_for() { echo "cargo test --locked --offline -p screenglow-devices $1"; }

# Runs one test; sets `status`, writes the output to $work/output.
run_test() {
    status=0
    (cd "$source" && $(command_for "$1") -- --exact "$2" --nocapture) >"$work/output" 2>&1 || status=$?
}

[ $# -gt 0 ] || : >"$here/summary.tsv"
failed=0
while IFS=$'\t' read -r name target test expected description; do
    [ -n "$name" ] || continue
    if [ $# -gt 0 ] && [[ " $* " != *" $name "* ]]; then continue; fi
    log="$here/logs/$name.log"
    {
        echo "mutation: $name"
        echo "meaning:  $description"
        echo "baseline: $baseline"
        echo "command:  $(command_for "$target") -- --exact $test --nocapture"
        echo "expected: /$expected/"
    } >"$log"

    run_test "$target" "$test"
    good=$status
    { echo; echo "== baseline: exit status $status"; grep -E '^test ' "$work/output" || true; } >>"$log"
    grep -qE '^test result: ok\. 1 passed' "$work/output" || good=none

    (cd "$source" && patch -p1 --no-backup-if-mismatch <"$here/patches/$name.patch") >/dev/null
    compiled=0
    (cd "$source" && $(command_for "$target") --no-run) >"$work/build" 2>&1 || compiled=$?
    { echo; echo "== mutant, build: exit status $compiled"; grep -E '^error|Executable' "$work/build" | clean || true; } >>"$log"
    run_test "$target" "$test"
    { echo; echo "== mutant, test: exit status $status"; sed -n '/^running /,$p' "$work/output" | clean | shorten; } >>"$log"
    (cd "$source" && patch -R -p1 --no-backup-if-mismatch <"$here/patches/$name.patch") >/dev/null
    diff -r "$work/pristine" "$source"

    result=survived
    if [ "$good" != 0 ]; then
        result="baseline failed"
    elif [ "$compiled" != 0 ]; then
        result="did not compile"
    elif [ "$status" = 101 ] && grep -qE '^test result: FAILED\. 0 passed; 1 failed' "$work/output"; then
        if grep -qE -- "$expected" "$work/output"; then result=detected; else result="failed differently"; fi
    elif [ "$status" != 0 ]; then
        result="other failure"
    fi
    echo "== verdict: $result" | sed 's/^/\n/' >>"$log"
    printf '%s\t%s\t%s\t%s\t%s\n' "$name" "$good" "$compiled" "$status" "$result" | tee -a "$work/verdicts" |
        { [ $# -gt 0 ] && cat || tee -a "$here/summary.tsv"; }
    [ "$result" = detected ] || failed=1
done <"$here/mutations.tsv"
exit $failed
