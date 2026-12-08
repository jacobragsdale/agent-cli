#!/usr/bin/env bash
# Tests for install.sh's steps, each in a throwaway HOME: the config include,
# PATH in the shell files, the shadowing binaries, sqlnet.ora, sudo keeping
# the proxy, and the Instant Client zip's sources. Never the network, never
# the real HOME. crates/cli/tests/install_sh.rs runs it; so can you:
#
#   bash scripts/install-test.sh
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT
failures=0
fail() { echo "FAIL: $*" >&2; failures=$((failures + 1)); }
expect() { # expect NAME ACTUAL WANTED
    [ "$2" = "$3" ] || fail "$1: got [$2], want [$3]"
}
contains() { # contains NAME FILE TEXT
    grep -qF -- "$3" "$2" || fail "$1: $2 lacks [$3]"
}

# A fresh HOME and the functions, with nothing run.
fresh() {
    HOME=$(mktemp -d "$work/home.XXXXXX")
    export HOME
    tmp=$(mktemp -d "$work/tmp.XXXXXX")
}
AGENT_CLI_INSTALL_LIB=1 source "$here/install.sh"
set +e +o pipefail
set -u

test_include_writes_a_new_config_with_the_team_include() {
    fresh
    local config=$HOME/.config/agent-cli/config.toml team=$HOME/.config/agent-cli/team.toml
    mkdir -p "$(dirname "$config")"
    include 1 "$config" "$team" >/dev/null
    contains "new config" "$config" 'include = ["~/.config/agent-cli/team.toml"]'
    expect "new config mode" "$(stat -c %a "$config")" 600
}

test_include_goes_under_an_existing_core_and_keeps_a_backup() {
    fresh
    local config=$HOME/config.toml
    printf '# mine\n[core]   # core things\nproxy = "none"\n\n[ado]\norg = "contoso"\n' >"$config"
    local before
    before=$(cat "$config")
    include 1 "$config" "$HOME/.config/agent-cli/team.toml" >/dev/null
    expect "under [core]" "$(sed -n 3p "$config")" 'include = ["~/.config/agent-cli/team.toml"]'
    expect "rest kept" "$(sed -n 4,6p "$config")" "$(printf 'proxy = "none"\n\n[ado]')"
    expect "backup" "$(cat "$config.bak")" "$before"
}

test_include_adds_a_core_before_the_first_table_or_at_the_end() {
    fresh
    local config=$HOME/config.toml
    printf 'title = "mine"\n[ado]\norg = "contoso"\n' >"$config"
    include 1 "$config" "$HOME/team.toml" >/dev/null
    expect "before the first table" "$(sed -n 2,3p "$config")" "$(printf '[core]\ninclude = ["~/team.toml"]')"
    expect "top-level key stays first" "$(sed -n 1p "$config")" 'title = "mine"'
    printf 'title = "mine"\n' >"$config"
    include 1 "$config" "$HOME/team.toml" >/dev/null
    expect "at the end" "$(tail -n 2 "$config" | head -n 1)" "[core]"
}

test_include_leaves_a_file_it_cannot_or_should_not_change() {
    fresh
    local config=$HOME/config.toml
    printf '[core]\ninclude = ["~/elsewhere/team.toml"]\n' >"$config"
    include 1 "$config" "$HOME/team.toml" >/dev/null
    expect "an include is kept" "$(cat "$config")" "$(printf '[core]\ninclude = ["~/elsewhere/team.toml"]')"
    printf 'core.proxy = "none"\n' >"$config"
    include 1 "$config" "$HOME/team.toml" >/dev/null
    expect "dotted core is kept" "$(cat "$config")" 'core.proxy = "none"'
    printf '[core]\nproxy = "none"\n' >"$config"
    include 0 "$config" "$HOME/team.toml" >/dev/null
    expect "after the first run the file is theirs" "$(cat "$config")" "$(printf '[core]\nproxy = "none"')"
}

test_path_goes_into_each_shell_file_once() {
    fresh
    printf 'PATH="$HOME/.local/bin:$PATH"\n' >"$HOME/.profile"
    : >"$HOME/.zshrc"
    PATH=/usr/bin:/bin path_files "$HOME/.local/bin" >"$tmp/said"
    PATH=/usr/bin:/bin path_files "$HOME/.local/bin" >/dev/null
    expect "profile already had it" "$(cat "$HOME/.profile")" 'PATH="$HOME/.local/bin:$PATH"'
    # shellcheck disable=SC2016
    expect "bashrc once" "$(grep -c 'export PATH="$HOME/.local/bin:$PATH"' "$HOME/.bashrc")" 1
    expect "zshrc once" "$(grep -c "$PATH_MARK" "$HOME/.zshrc")" 1
    # shellcheck disable=SC2016
    contains "the line for this terminal" "$tmp/said" 'export PATH="$HOME/.local/bin:$PATH"'
}

test_another_agent_cli_on_path_is_named() {
    fresh
    mkdir -p "$HOME/.local/bin" "$HOME/.cargo/bin" "$HOME/other"
    for bin in "$HOME/.local/bin" "$HOME/.cargo/bin" "$HOME/other"; do
        printf '#!/bin/sh\n' >"$bin/agent-cli"
        chmod 755 "$bin/agent-cli"
    done
    PATH="$HOME/other:$HOME/.local/bin" shadows "$HOME/.local/bin/agent-cli" 2>"$tmp/said"
    contains "before ours" "$tmp/said" "$HOME/other/agent-cli is another agent-cli"
    contains "cargo's" "$tmp/said" "$HOME/.cargo/bin/agent-cli is another agent-cli"
    expect "each once" "$(grep -c 'is another agent-cli' "$tmp/said")" 2
}

test_sqlnet_is_written_once_and_completed_when_it_lacks_the_key() {
    fresh
    local dir=$HOME/.config/agent-cli/oracle
    sqlnet "$dir" >/dev/null
    sqlnet "$dir" >/dev/null
    expect "written once" "$(grep -c '^DIAG_SIGHANDLER_ENABLED=FALSE' "$dir/sqlnet.ora")" 1
    printf 'SQLNET.ENCRYPTION_CLIENT=required\n' >"$dir/sqlnet.ora"
    sqlnet "$dir" >/dev/null
    contains "theirs kept" "$dir/sqlnet.ora" "SQLNET.ENCRYPTION_CLIENT=required"
    contains "key added" "$dir/sqlnet.ora" "DIAG_SIGHANDLER_ENABLED=FALSE"
}

test_sudo_keeps_the_proxy() {
    [ "$(id -u)" -ne 0 ] || return 0
    fresh
    mkdir -p "$tmp/bin"
    printf '#!/bin/sh\necho "$*" >>"%s"\n' "$tmp/sudo.log" >"$tmp/bin/sudo"
    chmod 755 "$tmp/bin/sudo"
    PATH="$tmp/bin:/usr/bin:/bin" as_root true
    expect "sudo argv" "$(tail -n 1 "$tmp/sudo.log")" "--preserve-env=$PROXY_VARS true"
}

test_the_zip_comes_from_the_mirror_then_oracle_and_must_match() {
    command -v curl >/dev/null && command -v sha256sum >/dev/null || return 0
    fresh
    mkdir -p "$tmp/releases/oracle" "$tmp/oracle"
    echo "the zip" >"$tmp/releases/$ORACLE_MIRROR"
    echo "the zip" >"$tmp/oracle/basiclite.zip"
    local ORACLE_ZIP_SHA256 ORACLE_ZIP_URL=file://$tmp/oracle/basiclite.zip
    ORACLE_ZIP_SHA256=$(sha256sum "$tmp/oracle/basiclite.zip" | cut -d' ' -f1)
    oracle_zip "$tmp/out.zip" "file://$tmp/releases" >"$tmp/said" 2>&1 || fail "the mirror"
    contains "the mirror first" "$tmp/said" "file://$tmp/releases/$ORACLE_MIRROR"
    rm "$tmp/releases/$ORACLE_MIRROR"
    oracle_zip "$tmp/out.zip" "file://$tmp/releases" >"$tmp/said" 2>&1 || fail "oracle's"
    contains "then oracle's" "$tmp/said" "$ORACLE_ZIP_URL"
    echo "not the zip" >"$tmp/oracle/basiclite.zip"
    if oracle_zip "$tmp/out.zip" "file://$tmp/releases" >"$tmp/said" 2>&1; then
        fail "a zip with another sha256 was taken"
    fi
    contains "says why" "$tmp/said" "sha256 differs"
}

ran=0
for test in $(declare -F | awk '{print $3}' | grep '^test_'); do
    "$test"
    ran=$((ran + 1))
done
if [ "$failures" -gt 0 ]; then
    echo "install-test: $failures failed" >&2
    exit 1
fi
echo "install-test: ok ($ran tests)"
