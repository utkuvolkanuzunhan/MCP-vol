#!/usr/bin/env bash
# One-time switch of npm + PyPI publishing to GitHub OIDC trusted publishing (no tokens, no 2FA per release).
#
# Run on the maintainer machine where `npm login` (account that owns the packages) and `gh auth login`
# (repository admin) are already done. The ONLY human input is the npm 2FA code asked once by the
# first `npm trust` call: tick "skip two-factor authentication for the next 5 minutes" there and the
# remaining packages go through without a code.
#
# PyPI has no CLI for pending publishers: this script prints the prefilled form values; an agent
# browser fills the form and the human only confirms PyPI's 2FA prompt if one appears.
#
# npm expires a new trusted publisher that has not published within 2 days, so run this right before
# pushing the next v* tag.
set -euo pipefail

REPO="utkuvolkanuzunhan/MCP-vol"
WORKFLOW="release.yml"
PACKAGES=(
  "@vthepro/mcp-vol-linux-x64"
  "@vthepro/mcp-vol-linux-arm64"
  "@vthepro/mcp-vol-darwin-x64"
  "@vthepro/mcp-vol-darwin-arm64"
  "@vthepro/mcp-vol-win32-x64"
  "mcp-vol"
)

npm_major_minor="$(npm --version)"
echo "npm ${npm_major_minor} (npm trust needs >= 11.15.0)"
if [ "$(printf '%s\n' 11.15.0 "$npm_major_minor" | sort -V | head -n1)" != "11.15.0" ]; then
  npm install -g npm@^11.15.0
fi

for pkg in "${PACKAGES[@]}"; do
  if npm trust list "$pkg" 2>/dev/null | grep -q "$WORKFLOW"; then
    echo "skip: $pkg already trusts $WORKFLOW"
    continue
  fi
  npm trust github "$pkg" --repo "$REPO" --file "$WORKFLOW" --allow-publish --yes
  sleep 2
done

# Turn the publish jobs on and give PyPI its deployment environment.
gh api -X PUT "repos/${REPO}/environments/pypi" >/dev/null
gh variable set PUBLISH_NPM --repo "$REPO" --body true
gh variable set PUBLISH_PYPI --repo "$REPO" --body true

cat <<EOF

npm: trusted publisher set for ${#PACKAGES[@]} packages; PUBLISH_NPM=true.
PyPI: open https://pypi.org/manage/account/publishing/ and add a pending GitHub publisher:
  PyPI project name: mcp-vol
  Owner:             utkuvolkanuzunhan
  Repository name:   MCP-vol
  Workflow name:     ${WORKFLOW}
  Environment name:  pypi
Then the next v* tag publishes everywhere with no code.
EOF
