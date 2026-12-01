#!/usr/bin/env sh
# Builds the release binary and installs it with a command name that you select.
#
#   ./scripts/install.sh                     # installs agent-swarm
#   ./scripts/install.sh --name crew         # installs crew
#   ./scripts/install.sh --name crew --dir ~/bin
set -eu

name="agent-swarm"
dir="${CARGO_HOME:-$HOME/.cargo}/bin"
while [ $# -gt 0 ]; do
  case "$1" in
    --name) name="$2"; shift 2 ;;
    --dir) dir="$2"; shift 2 ;;
    *) echo "unknown option: $1" >&2; exit 1 ;;
  esac
done

case "$name" in
  *[!A-Za-z0-9_-]*|"") echo "The name '$name' is not valid. Use only letters, digits, '-' and '_'." >&2; exit 1 ;;
esac

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
# The build-time name becomes the default name in the binary.
AGENT_SWARM_NAME="$name" cargo build --release

ext=""
[ -f target/release/agent-swarm.exe ] && ext=".exe"
mkdir -p "$dir"
cp "target/release/agent-swarm$ext" "$dir/$name$ext"
echo "Installed $dir/$name$ext"
