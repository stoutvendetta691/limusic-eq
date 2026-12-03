#!/usr/bin/env bash
# Replay the PEQ commits onto a newer Limusic release.
#
# The PEQ work is a series of commits on top of one upstream tag, the one recorded in
# build/portable-inputs.json ("upstream.tag"). This script fetches upstream's release tags, picks
# the newest (or the one asked for), and rebases that series onto it on a new branch,
# peq-on-<version>. It then records the new tag in build/portable-inputs.json and README-portable.md,
# and writes the result to dist/ as a git bundle and a patch. Run it from a clone of the fork with
# the PEQ branch checked out and nothing uncommitted. Nothing is pushed.
#
#   scripts/peq-follow-upstream.sh                        newest release, release candidates included
#   scripts/peq-follow-upstream.sh --channel stable       newest release without a -rc/-beta suffix
#   scripts/peq-follow-upstream.sh --tag v1.5.0-rc.3      that release
#
# If one commit clashes with the release, the whole series is tried again as a single change (so a
# clash with code that a later PEQ commit removed does not stop it).
#
# Exit codes: 0 done (or already on that release), 2 the PEQ conflicts with the release even as one
# change (the branch is left as it was; the message names the commit and files), 1 anything else.
# GitHub Actions: --github-output "$GITHUB_OUTPUT" writes tag, version, branch and changed, and a
# conflict is also written to $GITHUB_STEP_SUMMARY.
set -euo pipefail

upstream="https://github.com/SimoHypers/limusic.git"
channel="unstable"
tag=""
github_output=""
while [ $# -gt 0 ]; do
    case "$1" in
        --tag) tag="${2:-}"; shift 2 ;;
        --channel) channel="${2:-}"; shift 2 ;;
        --upstream) upstream="${2:-}"; shift 2 ;;
        --github-output) github_output="${2:-}"; shift 2 ;;
        -h|--help) sed -n '2,23p' "$0"; exit 0 ;;
        *) echo "Unknown option: $1" >&2; exit 1 ;;
    esac
done

fail() { echo "ERROR: $*" >&2; exit 1; }
summary() { if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then printf '%s\n' "$@" >> "$GITHUB_STEP_SUMMARY"; fi; }
output() { if [ -n "$github_output" ]; then printf '%s=%s\n' "$1" "$2" >> "$github_output"; fi; }
# A tag name goes into git commands, file names and sed: allow only what release tags use.
valid_tag() { [[ "$1" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]]; }

case "$channel" in unstable|stable) ;; *) fail "--channel is unstable or stable, not '$channel'." ;; esac
[ -z "$tag" ] || valid_tag "$tag" || fail "'$tag' does not look like a Limusic release tag (v1.2.3 or v1.2.3-rc.4)."

cd "$(git rev-parse --show-toplevel)"
inputs="build/portable-inputs.json"
[ -f "$inputs" ] || fail "Run this in a clone of the PEQ fork: $inputs is missing."
[ -z "$(git status --porcelain --untracked-files=no)" ] || fail "Commit or stash your changes first."

# Rebasing and the pin commit need a committer; use the machine's if it has one.
if [ -z "$(git config user.email || true)" ]; then
    export GIT_AUTHOR_NAME="${GIT_AUTHOR_NAME:-peq-follow-upstream}"
    export GIT_AUTHOR_EMAIL="${GIT_AUTHOR_EMAIL:-peq-follow-upstream@users.noreply.github.com}"
    export GIT_COMMITTER_NAME="${GIT_COMMITTER_NAME:-$GIT_AUTHOR_NAME}"
    export GIT_COMMITTER_EMAIL="${GIT_COMMITTER_EMAIL:-$GIT_AUTHOR_EMAIL}"
fi

base="$(sed -n 's/^ *"tag": *"\([^"]*\)".*/\1/p' "$inputs" | head -n 1)"
valid_tag "$base" || fail "Could not read the release the PEQ commits sit on (upstream.tag in $inputs)."

echo "==> Fetching Limusic's release tags from $upstream"
git fetch --quiet --no-tags "$upstream" "+refs/tags/v*:refs/tags/v*"
git rev-parse -q --verify "refs/tags/$base" >/dev/null || fail "Upstream has no tag $base."

if [ -z "$tag" ]; then
    # Version order, with v1.5.0-rc.3 before v1.5.0.
    list="$(git -c versionsort.suffix=- tag --list 'v*' --sort=-v:refname)"
    while IFS= read -r t; do
        valid_tag "$t" || continue
        if [ "$channel" = stable ] && [[ "$t" == *-* ]]; then continue; fi
        tag="$t"; break
    done <<< "$list"
    [ -n "$tag" ] || fail "No $channel release tag found upstream."
fi
git rev-parse -q --verify "refs/tags/$tag" >/dev/null || fail "Upstream has no tag $tag."
version="${tag#v}"
branch="peq-on-$version"
target="$(git rev-list -n 1 "refs/tags/$tag")"
echo "    PEQ commits sit on $base; newest $channel release: $tag"
output tag "$tag"
output version "$version"
output branch "$branch"

if [ "$tag" = "$base" ] || git merge-base --is-ancestor "$target" "refs/tags/$base"; then
    echo "==> Already on $tag or newer: nothing to replay."
    git checkout --quiet -B "$branch" HEAD
    output changed false
    exit 0
fi
git merge-base --is-ancestor "refs/tags/$base" HEAD || fail "This branch is not built on $base; check out the PEQ branch."

start="$(git rev-parse --abbrev-ref HEAD)"
head="$(git rev-parse HEAD)"
count="$(git rev-list --count "refs/tags/$base..HEAD")"
echo "==> Replaying $count PEQ commits from $base onto $tag (branch $branch)"
git checkout --quiet -B "$branch" HEAD
if ! git rebase --quiet --onto "$target" "refs/tags/$base" "$branch"; then
    # One commit can clash with the release even though the PEQ as a whole does not, for example
    # code that a later PEQ commit removed again. Try the whole PEQ as one change instead.
    stopped="$(git log -1 --format='%h %s' REBASE_HEAD 2>/dev/null || echo 'unknown commit')"
    git rebase --abort || true
    echo "    Commit $stopped clashes; applying the $count commits as one change instead."
    squashed="$(git commit-tree "$head^{tree}" -p "refs/tags/$base" \
        -m "PEQ for Limusic $tag" \
        -m "The $count PEQ commits $base..$(git rev-parse --short "$head"), applied as one change by scripts/peq-follow-upstream.sh.")"
    git checkout --quiet -B "$branch" "$target"
    if ! git cherry-pick "$squashed" >/dev/null; then
        files="$(git diff --name-only --diff-filter=U || true)"
        git cherry-pick --abort || true
        git checkout --quiet "$start" 2>/dev/null || true
        git branch -D "$branch" >/dev/null 2>&1 || true
        {
            echo "The PEQ does not apply cleanly to Limusic $tag."
            echo "Commit by commit it stopped at: $stopped"
            echo "Files that conflict (the PEQ as one change):"
            printf '  %s\n' $files
            echo "Nothing was changed. Ask Claude to carry the EQ onto $tag, with this message."
        } >&2
        summary "## PEQ does not apply to Limusic $tag" "" "Commit by commit it stopped at \`$stopped\`." "" \
            "Files that conflict (the PEQ as one change):" "$(printf -- '- `%s`\n' $files)" "" \
            "Nothing was built. Ask Claude to carry the EQ onto $tag, with this message."
        output changed conflict
        exit 2
    fi
    summary "Applied the PEQ to Limusic $tag as one change (commit by commit it stopped at \`$stopped\`)."
fi

# Record the new base, so the build info, the README and the next run know it.
sed -i -e "s/^\( *\"tag\": *\"\)[^\"]*\"/\1$tag\"/" -e "0,/^ *\"commit\": *\"[0-9a-f]*\"/s//    \"commit\": \"$target\"/" "$inputs"
sed -i "s|\(\[Limusic\](https://github.com/SimoHypers/limusic)\) [^ ]* with|\1 $version with|" README-portable.md
git add "$inputs" README-portable.md
git commit --quiet -m "chore: follow Limusic $tag" \
    -m "Replayed the PEQ commits from $base onto $tag with scripts/peq-follow-upstream.sh."

mkdir -p dist
git bundle create --quiet "dist/limusic-peq-$version.bundle" "refs/tags/$tag..$branch" 2>/dev/null \
    || git bundle create "dist/limusic-peq-$version.bundle" "refs/tags/$tag..$branch"
git format-patch --quiet --stdout "refs/tags/$tag..$branch" > "dist/limusic-peq-$version.patch"
output changed true
echo "==> Done: branch $branch is the PEQ on Limusic $tag."
echo "    dist/limusic-peq-$version.bundle and .patch hold it; build with scripts\\build-portable.ps1."
