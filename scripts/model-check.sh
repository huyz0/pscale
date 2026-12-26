#!/usr/bin/env bash
# Model-checks the TLA+ specifications in model/ with TLC, and proves each
# check can fail: every rule the design relies on is a flag in its spec, and
# the run with that flag turned the wrong way must find a violation.
#
#   scripts/model-check.sh           the specs as configured, then each mutant
#   scripts/model-check.sh --deep    TxlogRecovery with shared survivors, and
#                                    with two values, and three recoveries in
#                                    RecoveryClaims, as well: by hand, too long
#                                    for every push
#   scripts/model-check.sh --shard 2/4   every fourth run, from the second: CI
#                                    runs the four side by side
#
# Needs Java 11 or newer. tla2tools.jar is downloaded once, pinned by
# SHA-256, into ${XDG_CACHE_HOME:-~/.cache}/pscale. What each spec checks:
# model/README.md.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# The file of v1.8.0 is built anew from master now and then, under the same name.
TLA_VERSION=1.7.4
TLA_SHA256=936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88
TLA_URL="https://github.com/tlaplus/tlaplus/releases/download/v${TLA_VERSION}/tla2tools.jar"

deep=0
shard=1
shards=1
while [ $# -gt 0 ]; do
  case "$1" in
    --deep) deep=1 ;;
    --shard)
      [[ "${2:-}" =~ ^([1-9][0-9]?)/([1-9][0-9]?)$ ]] && [ "${BASH_REMATCH[1]}" -le "${BASH_REMATCH[2]}" ] ||
        { echo "model-check.sh: --shard needs k/n with k at most n" >&2; exit 2; }
      shard=${BASH_REMATCH[1]} shards=${BASH_REMATCH[2]}
      shift ;;
    *) echo "model-check.sh: unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done

command -v java >/dev/null || { echo "model-check: no java on PATH (Java 11 or newer)" >&2; exit 2; }

cache="${XDG_CACHE_HOME:-$HOME/.cache}/pscale"
jar="$cache/tla2tools-${TLA_VERSION}.jar"
sha() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }
if [ ! -f "$jar" ] || [ "$(sha "$jar")" != "$TLA_SHA256" ]; then
  mkdir -p "$cache"
  curl -fsSL -o "$jar.part" "$TLA_URL"
  got=$(sha "$jar.part")
  if [ "$got" != "$TLA_SHA256" ]; then
    rm -f "$jar.part"
    echo "model-check: tla2tools.jar SHA-256 $got, expected $TLA_SHA256" >&2
    exit 2
  fi
  mv "$jar.part" "$jar"
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
status=0
runs=0 # asked for, in every shard alike
ran=0

# tlc <module> <cfg file> <expect: ok|violated:<invariant>|violated:property> <label>
# A mutant must break the named safety invariant: another invariant or a
# parse error does not count as the check failing for the right reason. Runs
# are dealt to the shards in turn, so none is left out and none is a list.
tlc() {
  runs=$((runs + 1))
  [ $(((runs - 1) % shards + 1)) = "$shard" ] || return 0
  ran=$((ran + 1))
  local module=$1 cfg=$2 expect=$3 label=$4 out started=$SECONDS
  out="$work/$label.out"
  java -XX:+UseParallelGC -cp "$jar" tlc2.TLC -workers auto -deadlock \
    -metadir "$work/meta-$label" -config "$cfg" "model/$module.tla" >"$out" 2>&1 || true
  local got=error
  if grep -q "Model checking completed. No error has been found." "$out"; then
    got=ok
  elif inv=$(grep -Eo "Invariant [A-Za-z]+ is violated" "$out" | head -1 | cut -d' ' -f2); [ -n "$inv" ]; then
    got="violated:$inv"
  elif grep -Eq "Temporal propert(y [A-Za-z]+ was|ies were) violated" "$out"; then
    got="violated:property"
  fi
  local states
  states=$(grep -Eo "[0-9,]+ distinct states found" "$out" | tail -1 || true)
  if [ "$got" = "$expect" ]; then
    echo "model-check: $label: $got as expected (${states:-no state count}, $((SECONDS - started))s)"
  else
    echo "model-check: $label: expected $expect, got $got; TLC said:" >&2
    tail -40 "$out" >&2
    status=1
  fi
}

# derive <base cfg> <out cfg> <constant> <value>...: the base with constants
# replaced; fails if any constant is not in the base.
derive() {
  local base=$1 out=$2
  shift 2
  cp "model/$base" "$out"
  while [ "$#" -gt 0 ]; do
    if ! grep -Eq "^[[:space:]]*$1[[:space:]]*=" "$out"; then
      echo "model-check: no constant $1 in $base to set" >&2
      return 1
    fi
    sed -i.bak -E "s/^([[:space:]]*$1[[:space:]]*=).*/\\1 $2/" "$out" && rm -f "$out.bak"
    shift 2
  done
}

# mutant <module> <base cfg> <invariant> <constant> <wrong value>
mutant() {
  local module=$1 base=$2 inv=$3 name=$4 value=$5 cfg
  cfg="$work/$module-$name.cfg"
  if ! derive "$base" "$cfg" "$name" "$value" || cmp -s "$cfg" "model/$base"; then
    echo "model-check: $module: $name in $base is already $value" >&2
    status=1
    return
  fi
  # The mutant checks its one invariant alone, so the violation found is the
  # one the rule exists for, not a helper invariant that fails first.
  sed -i.bak -E "s/^INVARIANTS .*/INVARIANTS $inv/" "$cfg" && rm -f "$cfg.bak"
  tlc "$module" "$cfg" "violated:$inv" "$module-$name=$value"
}

tlc BucketHandover model/BucketHandover.cfg ok BucketHandover
mutant BucketHandover BucketHandover.cfg NoLostAck RejectAfterClose FALSE
mutant BucketHandover BucketHandover.cfg NoLostAck FoldBeforeMove FALSE
mutant BucketHandover BucketHandover.cfg NoWriteBelowRead UseTsFloor FALSE
mutant BucketHandover BucketHandover.cfg WriteOrder FloorCoversWrites FALSE

# A pipelined extended-query exchange with errors (OQ-51): six messages.
tlc WireExtended model/WireExtended.cfg ok WireExtended
mutant WireExtended WireExtended.cfg ReplyOrder InOrder FALSE
mutant WireExtended WireExtended.cfg NothingAfterError SkipUntilSync FALSE
mutant WireExtended WireExtended.cfg OneReadyPerSync ReadyOnlyAtSync FALSE
mutant WireExtended WireExtended.cfg CommitAtCleanSync AbortOnError FALSE

# Compaction against concurrent folds, out-of-order commits and a moving GC
# horizon (OQ-54): two keys, three timestamps, three SSTs, two jobs in flight.
tlc Compaction model/Compaction.cfg ok Compaction
for rule in KeepNewestBelow DeletesAtBottom BottomCoversAll CapHorizon UseTsFloor UseCas; do
  mutant Compaction Compaction.cfg SnapshotStable "$rule" FALSE
done

# The storage path (OQ-58): one leader with three timestamps, two leaders with
# a compaction, two leaders with a restart, a node elected twice.
tlc Flush model/Flush.cfg ok Flush
tlc Flush model/FlushFailover.cfg ok FlushFailover
tlc Flush model/FlushRestart.cfg ok FlushRestart
tlc Flush model/FlushReelect.cfg ok FlushReelect
for rule in DropInstalled DropOldest HorizonOpen; do
  mutant Flush Flush.cfg SnapshotReads "$rule" FALSE
done
mutant Flush Flush.cfg NewerInMemory DropUnseen FALSE
for rule in StopAtTerm CheckHorizon CheckReadTs ReadAtFolded; do
  mutant Flush FlushFailover.cfg SnapshotReads "$rule" FALSE
done
for rule in TermFence UseCas RetireFirst; do
  mutant Flush FlushFailover.cfg NoDangling "$rule" FALSE
done
mutant Flush Flush.cfg NeverRefused DeleteUnread FALSE
mutant Flush FlushReelect.cfg SnapshotReads ForgetFiles FALSE
mutant Flush FlushReelect.cfg NoDangling JobTerm FALSE
mutant Flush FlushRestart.cfg SnapshotReads LoadFirst FALSE
mutant Flush FlushRestart.cfg NothingLost PurgeInstalled FALSE
mutant Flush FlushRestart.cfg Ordered FloorLogged FALSE

# Two-phase commit across groups (OQ-65): two groups with one leader change
# each, two with up to three leaders, three groups with one change; and real-time order by commit wait.
tlc TwoPhase model/TwoPhase.cfg ok TwoPhase
tlc TwoPhase model/TwoPhaseTerms.cfg ok TwoPhaseTerms
tlc TwoPhase model/TwoPhaseThree.cfg ok TwoPhaseThree
mutant TwoPhase TwoPhaseTerms.cfg ToldTruth AnswerReady FALSE
for rule in LogFirst LogAbortFirst KeepUntilAcked AckLogged AckTerm; do
  mutant TwoPhase TwoPhase.cfg Atomic "$rule" FALSE
done
for rule in NoEndsBranch SilentInLog SilentK VoteTerm InquireTerm AbortDurable; do
  mutant TwoPhase TwoPhase.cfg ToldTruth "$rule" FALSE
done
for rule in UseMax WaitPrepared ObserveRead LeaderFloor; do
  mutant TwoPhase TwoPhase.cfg SnapshotReads "$rule" FALSE
done
mutant TwoPhase TwoPhase.cfg Whole CountWrites FALSE
tlc CommitWait model/CommitWait.cfg ok CommitWait
for rule in WaitToAnswer WaitToShow ReadLatest; do
  mutant CommitWait CommitWait.cfg RealTime "$rule" FALSE
done

# Deadlocks across groups (OQ-68): three transactions, each waiting twice; four,
# with one more to take what another lets go; and three waiting once, with the
# property that every deadlock ends.
tlc GroupDeadlock model/GroupDeadlock.cfg ok GroupDeadlock
tlc GroupDeadlock model/GroupDeadlockFour.cfg ok GroupDeadlockFour
tlc GroupDeadlock model/GroupDeadlockEnds.cfg ok GroupDeadlockEnds
for rule in LookTwice OwnToo SameWait; do
  mutant GroupDeadlock GroupDeadlock.cfg NoPhantom "$rule" FALSE
done
mutant GroupDeadlock GroupDeadlockFour.cfg NoPhantom InOrder FALSE
mutant GroupDeadlock GroupDeadlock.cfg OneVictim Grants FALSE
derive GroupDeadlockEnds.cfg "$work/ends.cfg" Yields FALSE
tlc GroupDeadlock "$work/ends.cfg" violated:property GroupDeadlock-Yields=FALSE

# Locks of the partitions of a divided table (OQ-102): two writers and two definitions.
tlc PartLocks model/PartLocks.cfg ok PartLocks
for rule in GiveBack Aside; do
  mutant PartLocks PartLocks.cfg NoneOfIt "$rule" FALSE
done
for rule in Compare Fences; do
  mutant PartLocks PartLocks.cfg Knows "$rule" FALSE
done

# SERIALIZABLE in a spread database (OQ-79): two transactions and a lost leader,
# and three transactions.
tlc SerialPrepare model/SerialPrepare.cfg ok SerialPrepare
tlc SerialPrepare model/SerialPrepareThree.cfg ok SerialPrepareThree
for rule in ReadersWait Validates InDoubt Holds AsksReaders LogsReads; do
  mutant SerialPrepare SerialPrepare.cfg Serial "$rule" FALSE
done
mutant SerialPrepare SerialPrepare.cfg OneCommits OlderWaits FALSE
mutant SerialPrepare SerialPrepare.cfg NoneStuck YoungerFails FALSE

# The plan cache and prepared statements against concurrent DDL (OQ-52): two
# sessions, two tables, three DDL commits.
tlc PlanCache model/PlanCache.cfg ok PlanCache
mutant PlanCache PlanCache.cfg NoStalePlan KeyByVersion FALSE
mutant PlanCache PlanCache.cfg NoStalePlan CheckTables FALSE

# The stored catalog's locks, views and versions (OQ-57): three sessions, two
# rows, one index, one table name, four commits.
tlc CatalogDdl model/CatalogDdl.cfg ok CatalogDdl
for rule in TableLock ViewAfterLock NewestIndexes BackfillNewest; do
  mutant CatalogDdl CatalogDdl.cfg IndexExact "$rule" FALSE
done
mutant CatalogDdl CatalogDdl.cfg SnapshotReads HideLater FALSE
mutant CatalogDdl CatalogDdl.cfg NameOnce UniqueName FALSE
mutant CatalogDdl CatalogDdl.cfg CachedIsCommitted VersionIsTs FALSE

# One query's parts on several threads (OQ-70): the reader and two helpers,
# four parts of two batches, two kept ahead; and that the query ends.
tlc HelperJob model/HelperJob.cfg ok HelperJob
mutant HelperJob HelperJob.cfg Bounded OnlyNext FALSE
mutant HelperJob HelperJob.cfg Quiet Dismiss FALSE
derive HelperJob.cfg "$work/told.cfg" TellOnLeave FALSE
tlc HelperJob "$work/told.cfg" violated:property HelperJob-TellOnLeave=FALSE

# What one query takes of the memory of all (OQ-95): two threads that
# reserve and free, others that take from the pool too.
tlc QueryPool model/QueryPool.cfg ok QueryPool
mutant QueryPool QueryPool.cfg Covered LookAfter FALSE
mutant QueryPool QueryPool.cfg Covered CountFirst FALSE

# Raft inside one configuration: five terms, two entries, two values, no
# loss; long enough for an old-term entry to be overwritten.
tlc MC_TxlogRecovery model/TxlogRaft.cfg ok TxlogRaft
mutant MC_TxlogRecovery TxlogRaft.cfg AckedAgree CurrentTermCommit FALSE
mutant MC_TxlogRecovery TxlogRaft.cfg AckedAgree WeakQuorum TRUE

# AZ+1 recovery: up to three voters lost, racing recoverers.
tlc MC_TxlogRecovery model/TxlogRecovery.cfg ok TxlogRecovery
mutant MC_TxlogRecovery TxlogRecovery.cfg AckSurvives WeakQuorum TRUE
mutant MC_TxlogRecovery TxlogRecovery.cfg AckSurvives UsePromise FALSE
mutant MC_TxlogRecovery TxlogRecovery.cfg AckSurvives MinRecoverers 2
mutant MC_TxlogRecovery TxlogRecovery.cfg AckSurvives AdoptBest FALSE

# The same recoveries message by message, each claiming its epoch first.
tlc RecoveryClaims model/RecoveryClaims.cfg ok RecoveryClaims
for rule in ClaimFirst ClaimByCas KeepClaim; do
  mutant RecoveryClaims RecoveryClaimsThree.cfg NeverBlocked "$rule" FALSE
done
mutant RecoveryClaims RecoveryClaims.cfg LeaderComplete Bound FALSE
# A leader that frees a voter bound by a recovery that came to nothing.
tlc RecoveryClaims model/RecoveryClaimsLed.cfg ok RecoveryClaimsLed
mutant RecoveryClaims RecoveryClaimsLed.cfg LeaderComplete FreeByCas FALSE
mutant RecoveryClaims RecoveryClaimsLed.cfg AckSurvives Remember FALSE

# A member behind the purge point that begins anew.
tlc LogBase model/LogBase.cfg ok LogBase
mutant LogBase LogBase.cfg Safe PurgeCommitted FALSE
mutant LogBase LogBase.cfg Safe HeedCommit FALSE
mutant LogBase LogBase.cfg Ordered DropAll FALSE
mutant LogBase LogBaseThree.cfg Safe HeedTerm FALSE

if [ "$deep" = 1 ]; then
  # Racing recoverers that share survivors; and a second value, so that
  # survivors' logs can differ by last term as well as length.
  for change in "SharePromises TRUE" "MaxVal 2"; do
    set -- $change
    deep_cfg="$work/TxlogRecovery-deep-$1.cfg"
    if derive TxlogRecovery.cfg "$deep_cfg" "$1" "$2" && ! cmp -s "$deep_cfg" model/TxlogRecovery.cfg; then
      tlc MC_TxlogRecovery "$deep_cfg" ok "TxlogRecovery-deep-$1=$2"
    else
      echo "model-check: setting $1 to $2 did not change TxlogRecovery.cfg" >&2
      status=1
    fi
  done
  # A third recovery, after two that left survivors bound.
  tlc RecoveryClaims model/RecoveryClaimsThree.cfg ok RecoveryClaimsThree
fi

if [ "$ran" = 0 ]; then
  echo "model-check: shard $shard/$shards has nothing to run" >&2
  status=1
fi
[ "$status" = 0 ] && echo "model-check: ok ($ran of $runs runs, shard $shard/$shards)"
exit "$status"
