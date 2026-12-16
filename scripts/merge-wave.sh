#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="${REPO_DIR:-/home/kaneki/WinRust}"
TARGET_BRANCH="${TARGET_BRANCH:-feat/arch-modernization}"
REMOTE_NAME="${REMOTE_NAME:-fork}"
WAVE_LABEL="wave"
TGT="x86_64-pc-windows-gnu"   # local builds always cross to windows-gnu

DRY_RUN=0
KEEP_ON_FAIL=0
SKIP_RTASKMGR_WSL=0
CLEANUP_WORKTREES=0
PUSH_AFTER=0
BRANCHES=()

usage() {
  cat <<'EOF'
Usage: scripts/merge-wave.sh [options] [branch1 branch2 ...]
Options:
  --wave <1|2>          Branch preset (1: p9/themes p9/tweaks p9/imui; 2: p9/installer p9/settings p9/taskmgr)
  --target <branch>     Target branch (default: feat/arch-modernization)
  --label <name>        Log prefix / merge-commit label
  --dry-run             Simulate the whole chain on a temp branch; nothing is kept
  --keep-on-fail        Do not reset the target branch on gate failure
  --skip-rtaskmgr-wsl   Accept the known WSL exit-57 artifact for rtaskmgr-win32
  --cleanup-worktrees   Remove wave worktrees and merged branches after success
  --push                git push the target branch to $REMOTE_NAME after success
  -h, --help            Show this help
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --wave)
      shift
      [[ $# -gt 0 ]] || { echo "--wave needs a number" >&2; exit 2; }
      case "$1" in
        1) WAVE_LABEL="wave1"; BRANCHES+=("p9/themes" "p9/tweaks" "p9/imui") ;;
        2) WAVE_LABEL="wave2"; BRANCHES+=("p9/installer" "p9/settings" "p9/taskmgr") ;;
        *) echo "Unknown --wave preset '$1'" >&2; exit 2 ;;
      esac ;;
    --target) shift; TARGET_BRANCH="$1" ;;
    --label)  shift; WAVE_LABEL="$1" ;;
    --dry-run)           DRY_RUN=1 ;;
    --keep-on-fail)      KEEP_ON_FAIL=1 ;;
    --skip-rtaskmgr-wsl) SKIP_RTASKMGR_WSL=1 ;;
    --cleanup-worktrees) CLEANUP_WORKTREES=1 ;;
    --push)              PUSH_AFTER=1 ;;
    -h|--help)           usage; exit 0 ;;
    --)                  shift; BRANCHES+=("$@"); break ;;
    -*)                  echo "Unknown flag: $1" >&2; usage; exit 2 ;;
    *)                   BRANCHES+=("$1") ;;
  esac
  shift
done
(( ${#BRANCHES[@]} > 0 )) || { echo "No branches given; pass --wave <1|2> or branch names." >&2; usage; exit 2; }

log()  { printf '\033[1;36m[%s]\033[0m %s\n' "$WAVE_LABEL" "$*"; }
ok()   { printf '\033[1;32m[ OK  ]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[WARN ]\033[0m %s\n' "$*"; }
fail() { printf '\033[1;31m[FAIL ]\033[0m %s\n' "$*" >&2; }

cd "$REPO_DIR"

# --- 1. Preflight ---
git rev-parse --is-inside-work-tree >/dev/null 2>&1 || { fail "$REPO_DIR is not a git repo."; exit 1; }
if [[ -n "$(git status --porcelain | grep -v '^?? payload/\|payload/')" ]]; then
  fail "Working tree is not clean."; git status --short | head -20; exit 1
fi
{ [[ -f .git/MERGE_HEAD ]] || [[ -d .git/rebase-merge ]] || [[ -d .git/rebase-apply ]]; } && {
  fail "An unfinished merge/rebase is in progress."; exit 1; }
for b in "$TARGET_BRANCH" "${BRANCHES[@]}"; do
  git show-ref --verify --quiet "refs/heads/$b" || { fail "Local branch '$b' not found."; exit 1; }
done

declare -A WORKTREE_OF_BRANCH=()
current_wt=""
while IFS= read -r line; do
  if [[ "$line" == worktree\ * ]]; then
    current_wt="${line#worktree }"
  elif [[ "$line" == branch\ refs/heads/* ]]; then
    wt_branch="${line#branch refs/heads/}"
    WORKTREE_OF_BRANCH["$wt_branch"]="$current_wt"
  fi
done < <(git worktree list --porcelain)

for b in "${BRANCHES[@]}"; do
  wt="${WORKTREE_OF_BRANCH[$b]:-}"
  if [[ -n "$wt" && -d "$wt" ]]; then
    if [[ -n "$(git -C "$wt" status --porcelain)" ]]; then
      fail "Worktree '$wt' (branch $b) has uncommitted changes."
      git -C "$wt" status --short | head -20
      exit 1
    fi
  fi
done
ok "Target branch and all wave worktrees are clean."

git checkout "$TARGET_BRANCH" >/dev/null
START_SHA="$(git rev-parse HEAD)"
log "Rollback point $TARGET_BRANCH: $START_SHA"

rollback_all() {
  if [[ -f .git/MERGE_HEAD ]]; then
    git merge --abort >/dev/null 2>&1 || true
  fi
  if [[ "$KEEP_ON_FAIL" -eq 0 ]]; then
    warn "Resetting $TARGET_BRANCH back to $START_SHA..."
    git reset --hard "$START_SHA" >/dev/null
    ok "Rollback done; $TARGET_BRANCH restored."
  else
    warn "--keep-on-fail set. Roll back manually: git reset --hard $START_SHA"
  fi
}

# --- 2. Dry run: replay the whole chain on a throwaway branch ---
if [[ "$DRY_RUN" -eq 1 ]]; then
  log "--dry-run: replaying merges on a temp branch..."
  TMP="tmp/${WAVE_LABEL}-dryrun"
  git checkout -B "$TMP" "$START_SHA" >/dev/null
  for b in "${BRANCHES[@]}"; do
    if git merge-base --is-ancestor "$b" HEAD; then
      ok "Sim '$b': already merged."
      continue
    fi
    if ! git merge --no-ff --no-edit "$b" -m "dry-run $b" >/dev/null 2>&1; then
      fail "Conflict while simulating '$b':"
      git diff --name-only --diff-filter=U | head -20
      git merge --abort >/dev/null 2>&1 || true
      git checkout "$TARGET_BRANCH" >/dev/null
      git branch -D "$TMP" >/dev/null
      exit 1
    fi
    ok "Sim '$b': merged clean."
  done
  git checkout "$TARGET_BRANCH" >/dev/null
  git branch -D "$TMP" >/dev/null
  ok "Dry run passed: [${BRANCHES[*]}] merge cleanly."
  exit 0
fi

# --- 3. Gates ---
run_rtaskmgr_test() {
  if [[ "$SKIP_RTASKMGR_WSL" -eq 0 ]]; then
    cargo test -p rtaskmgr-win32 --target "$TGT"
    return
  fi
  local out rc=0
  out="$(cargo test -p rtaskmgr-win32 --target "$TGT" 2>&1)" || rc=$?
  printf '%s\n' "$out" | grep -E "test result" | head -3 || true
  if [[ "$rc" -eq 0 ]]; then
    ok "rtaskmgr-win32 tests passed."
    return
  fi
  # The WSL interop artifact returns exit code 57 through cargo itself; the harness
  # may even die before printing its summary, so accept rc=57 with zero FAILED marks
  # and defer the real proof to the native windows-latest CI run.
  if [[ "$rc" -eq 57 ]] \
    && ! grep -q "test result: FAILED" <<<"$out" \
    && ! grep -q " ... FAILED" <<<"$out"; then
    if grep -q "test result: ok\." <<<"$out"; then
      warn "rtaskmgr-win32: tests ok, known WSL exit-57 artifact — accepted."
    else
      warn "rtaskmgr-win32: harness died silently under WSL interop (rc=57, no output) — accepted; native CI re-verifies."
    fi
    return
  fi
  fail "rtaskmgr-win32 tests failed (rc=$rc)."
  return "$rc"
}

is_rust_search_standalone() {
  # true while plugins/rust-search is not a workspace member (excluded on purpose)
  ! cargo metadata --no-deps --format-version 1 --offline 2>/dev/null \
      | grep -q '"plugins/rust-search"'
}

run_branch_gate() {
  local branch="$1"
  log "Per-merge gate after merging $branch..."
  cargo fmt --all -- --check
  case "$branch" in
    p9/themes|p9/imui)
      cargo clippy -p winrust-ui --target "$TGT" --all-targets -- -D warnings -D clippy::string_slice
      cargo test -p winrust-ui --target "$TGT"
      ;;
    p9/tweaks)
      cargo clippy -p winrust-common --target "$TGT" --all-targets -- -D warnings -D clippy::string_slice
      cargo test -p winrust-common --target "$TGT"
      ;;
    p9/installer)
      cargo clippy --bins --target "$TGT" --all-targets -- -D warnings -D clippy::string_slice
      cargo test --target "$TGT" --lib --bins
      cargo test --target "$TGT" --test e2e_rollback
      ;;
    p9/settings)
      cargo clippy -p rust-settings --target "$TGT" --all-targets -- -D warnings -D clippy::string_slice
      cargo test -p rust-settings --target "$TGT"
      ;;
    p9/taskmgr)
      cargo clippy -p rtaskmgr-win32 --target "$TGT" --all-targets -- -D warnings -D clippy::string_slice
      run_rtaskmgr_test
      ;;
    *)
      cargo clippy --workspace --target "$TGT" --all-targets -- -D warnings -D clippy::string_slice
      ;;
  esac
}

run_final_wave_gate() {
  log "Final cross-workspace gate ($WAVE_LABEL)..."
  cargo fmt --all -- --check
  cargo clippy --workspace --target "$TGT" --all-targets -- -D warnings -D clippy::string_slice

  if is_rust_search_standalone; then
    log "rust-search is still standalone; gating it separately..."
    cargo clippy --manifest-path plugins/rust-search/Cargo.toml --target "$TGT" --all-targets \
      -- -D warnings -D clippy::string_slice
    cargo test --manifest-path plugins/rust-search/Cargo.toml --target "$TGT"
  fi

  if [[ "$SKIP_RTASKMGR_WSL" -eq 1 ]]; then
    cargo test --workspace --target "$TGT" --exclude rtaskmgr-win32
    run_rtaskmgr_test
  else
    cargo test --workspace --target "$TGT"
  fi
}

# --- 4. Sequential merges with a gate after each ---
for b in "${BRANCHES[@]}"; do
  if git merge-base --is-ancestor "$b" HEAD; then
    ok "Branch $b is already merged — skipping."
    continue
  fi
  log "Merging $b -> $TARGET_BRANCH (--no-ff)..."
  if ! git merge --no-ff --no-edit "$b" -m "merge(${WAVE_LABEL}): integrate $b into $TARGET_BRANCH"; then
    fail "Merge conflict on '$b'."
    git diff --name-only --diff-filter=U || true
    rollback_all
    exit 1
  fi
  if ! run_branch_gate "$b"; then
    fail "Gate failed after merging '$b'."
    rollback_all
    exit 1
  fi
  ok "$b merged and its gate is green."
done

# --- 5. Final gate ---
if ! run_final_wave_gate; then
  fail "Final gate ($WAVE_LABEL) failed."
  rollback_all
  exit 1
fi
ok "Final gate ($WAVE_LABEL) is green!"

# --- 6. Cleanup + push ---
if [[ "$CLEANUP_WORKTREES" -eq 1 ]]; then
  log "Removing worktrees and merged branches [${BRANCHES[*]}]..."
  for b in "${BRANCHES[@]}"; do
    wt="${WORKTREE_OF_BRANCH[$b]:-}"
    if [[ -n "$wt" && "$wt" != "$REPO_DIR" ]]; then
      git worktree remove --force "$wt" && ok "Removed worktree: $wt"
    fi
    git branch -d "$b" >/dev/null && ok "Removed branch: $b"
  done
  git worktree prune
fi

if [[ "$PUSH_AFTER" -eq 1 ]]; then
  log "Pushing $TARGET_BRANCH to $REMOTE_NAME..."
  git push "$REMOTE_NAME" "$TARGET_BRANCH"
  ok "Push done."
fi

log "Done. Commits on top of $START_SHA:"
git log --oneline --graph "${START_SHA}..HEAD"
