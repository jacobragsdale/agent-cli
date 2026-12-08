#!/usr/bin/env bash
# Install or update agent-cli from the team's Artifact Keeper, on Ubuntu (WSL
# included), 22.04 or newer, x86_64:
#
#   curl -fsSL https://keeper.contoso.example/api/v1/repositories/agent-cli/download/latest/install.sh | bash
#
# Run it again to update; every step is idempotent. In this order, so a
# blocked download or a missing sudo never costs the binary:
#   ~/.local/bin/agent-cli                  the binary, checked against its .sha256
#   ~/.config/agent-cli/team.toml           the team's config, replaced on every run
#   ~/.config/agent-cli/config.toml         yours: created (0600) on the first run,
#                                           or given [core] include = [the team's]
#   PATH                                    ~/.local/bin in ~/.profile, ~/.bashrc and
#                                           ~/.zshrc, and any other agent-cli on PATH
#                                           (~/.cargo/bin's) named
# with no sudo; then, unless AGENT_CLI_NO_ORACLE=1, which only an Oracle
# connection needs, and none of it fatal:
#   unzip, patchelf, libaio                 from apt, with sudo (the proxy kept)
#   ~/.local/opt/oracle/instantclient_23_26 Oracle Instant Client Basic Light,
#                                           pinned and checked, run path set and
#                                           libaio.so.1 linked inside it
#   ~/.config/agent-cli/oracle/sqlnet.ora   DIAG_SIGHANDLER_ENABLED=FALSE, kept
#                                           across Instant Client upgrades
# and last `agent-cli init`: the network, the az login, the team's logins from
# Key Vault, the AKS clusters, then doctor.
#
#   AGENT_CLI_RELEASES        where releases are (release-build.sh sets the
#                             default from team.toml's [core] releases)
#   AGENT_CLI_VERSION         a version to install, such as 0.2.0; default latest
#   AGENT_CLI_NO_ORACLE=1     skip apt and Oracle Instant Client
#   AGENT_CLI_ORACLE_ZIP_URL  the Instant Client zip from elsewhere (its sha256
#                             must still match); by default the releases'
#                             oracle/instantclient-basiclite.zip, then Oracle's
#   AGENT_CLI_NO_INIT=1       stop before `agent-cli init`
set -euo pipefail

RELEASES_DEFAULT=https://keeper.contoso.example/api/v1/repositories/agent-cli/download
ORACLE_ZIP_URL=https://download.oracle.com/otn_software/linux/instantclient/2326400/instantclient-basiclite-linux.x64-23.26.4.0.0.zip
ORACLE_ZIP_SHA256=d049e593bba0041feb15c14ea894e2f1a437377462b99d9bdb6b7ab30b2dd660
# Where a team mirrors that zip in its releases repository (the same bytes).
ORACLE_MIRROR=oracle/instantclient-basiclite.zip
# The directory the zip unpacks to; team.toml's [sql] oracle_client_dir names it.
ORACLE_DIR=instantclient_23_26
TARBALL=agent-cli-x86_64-linux.tar.gz
# sudo drops these by default, and apt behind a proxy then hangs.
PROXY_VARS=http_proxy,https_proxy,HTTP_PROXY,HTTPS_PROXY,no_proxy,NO_PROXY
# What each shell file gets, once, to put ~/.local/bin on PATH.
PATH_MARK='# agent-cli: ~/.local/bin on PATH'

say() { echo "install: $*"; }
warn() { echo "install: warning: $*" >&2; }
die() { echo "install: $*" >&2; exit 1; }
fetch() { curl -fsSL --retry 3 --connect-timeout 15 "$@"; }

# True when a controlling terminal can actually be opened (unlike `[ -r /dev/tty ]`,
# which checks file mode and returns true in headless Linux sessions).
has_tty() {
    ( : </dev/tty ) 2>/dev/null
}

# Runs a command as root: itself when root, else sudo keeping the proxy, and
# without a prompt when nobody can answer one. Fails (never exits) otherwise.
as_root() {
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    elif ! command -v sudo >/dev/null; then
        warn "there is no sudo to run: $*"
        return 1
    elif sudo -n true 2>/dev/null; then
        sudo --preserve-env="$PROXY_VARS" "$@"
    elif has_tty; then
        sudo --preserve-env="$PROXY_VARS" "$@" </dev/tty
    else
        warn "sudo wants a password and there is no terminal to type it in: $*"
        return 1
    fi
}

# Installs the apt packages the Instant Client needs that are missing.
packages() {
    command -v dpkg-query >/dev/null || { warn "no dpkg-query: install unzip, patchelf and libaio yourself"; return 1; }
    installed() { dpkg-query -W -f='${Status}' "$1" 2>/dev/null | grep -q 'ok installed'; }
    local missing=() pkg aio=present
    for pkg in unzip patchelf; do
        installed "$pkg" || missing+=("$pkg")
    done
    installed libaio1t64 || installed libaio1 || aio=missing
    [ ${#missing[@]} -gt 0 ] || [ "$aio" = missing ] || return 0
    as_root env DEBIAN_FRONTEND=noninteractive apt-get update -qq || return 1
    if [ "$aio" = missing ]; then
        # 24.04 renamed libaio1 to libaio1t64 (the 64-bit time_t transition).
        if apt-cache show libaio1t64 >/dev/null 2>&1; then missing+=(libaio1t64); else missing+=(libaio1); fi
    fi
    say "installing with apt: ${missing[*]}"
    as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "${missing[@]}" >/dev/null
}

# The Instant Client zip, checked: from AGENT_CLI_ORACLE_ZIP_URL, else the
# team's mirror beside the releases, else Oracle.
oracle_zip() {
    local out=$1 base=$2 url urls
    if [ -n "${AGENT_CLI_ORACLE_ZIP_URL:-}" ]; then
        urls=("$AGENT_CLI_ORACLE_ZIP_URL")
    else
        urls=("$base/$ORACLE_MIRROR" "$ORACLE_ZIP_URL")
    fi
    for url in "${urls[@]}"; do
        fetch -o "$out" "$url" 2>/dev/null || continue
        if echo "$ORACLE_ZIP_SHA256  $out" | sha256sum -c --quiet - >/dev/null 2>&1; then
            say "Oracle Instant Client from $url"
            return 0
        fi
        warn "$url is not the pinned Instant Client zip (its sha256 differs)"
    done
    return 1
}

# Oracle Instant Client, unpacked once per pinned zip. The zip's libraries
# find each other only through LD_LIBRARY_PATH, so their run path is set to
# their own directory, and 24.04's libaio.so.1t64 is linked as the
# libaio.so.1 they ask for, inside that directory, so nothing system-wide
# changes.
oracle() {
    local base=$1 root=$HOME/.local/opt/oracle
    local dir=$root/$ORACLE_DIR
    if [ "$(cat "$dir/.agent-cli-zip-sha256" 2>/dev/null)" != "$ORACLE_ZIP_SHA256" ]; then
        command -v unzip >/dev/null && command -v patchelf >/dev/null ||
            { warn "unzip and patchelf are needed to unpack the Instant Client"; return 1; }
        oracle_zip "$tmp/oracle.zip" "$base" ||
            { warn "could not download the Instant Client zip; mirror it at \$AGENT_CLI_RELEASES/$ORACLE_MIRROR or set AGENT_CLI_ORACLE_ZIP_URL"; return 1; }
        unzip -q "$tmp/oracle.zip" -d "$tmp/oracle" || return 1
        local lib
        for lib in "$tmp/oracle/$ORACLE_DIR"/{libclntsh.so.*,libclntshcore.so.*,libnnz.so}; do
            [ -e "$lib" ] || continue
            # shellcheck disable=SC2016 # $ORIGIN is the loader's, not the shell's
            [ -L "$lib" ] || patchelf --set-rpath '$ORIGIN' "$lib" || return 1
        done
        echo "$ORACLE_ZIP_SHA256" >"$tmp/oracle/$ORACLE_DIR/.agent-cli-zip-sha256" || return 1
        mkdir -p "$root" || return 1
        rm -rf "${dir:?}" || return 1
        mv "$tmp/oracle/$ORACLE_DIR" "$dir" || return 1
    fi
    local system=/usr/lib/x86_64-linux-gnu
    if [ ! -e "$system/libaio.so.1" ] && [ -e "$system/libaio.so.1t64" ]; then
        ln -sfn "$system/libaio.so.1t64" "$dir/libaio.so.1" || return 1
    fi
    say "Oracle Instant Client in $dir"
}

# The sqlnet.ora agent-cli's Oracle client reads, outside the Instant Client
# directory an upgrade replaces: OCI's own signal handlers would otherwise
# take the Ctrl-C that cancels a statement.
sqlnet() {
    local dir=$1 file=$1/sqlnet.ora
    mkdir -p "$dir"
    if [ ! -e "$file" ]; then
        printf '# Written by install.sh: OCI leaves signals to agent-cli.\nDIAG_SIGHANDLER_ENABLED=FALSE\n' >"$file"
        say "wrote $file"
    elif ! grep -q '^[[:space:]]*DIAG_SIGHANDLER_ENABLED' "$file"; then
        printf '\nDIAG_SIGHANDLER_ENABLED=FALSE\n' >>"$file"
        say "added DIAG_SIGHANDLER_ENABLED=FALSE to $file"
    fi
}

# Adds the include to the person's own config.toml on the first run (when
# the team's file was not there yet): a new file, or the line under its
# [core], or a [core] before its first table. After that the file is theirs,
# and a missing include is only reported. A changed file's old text is kept
# as config.toml.bak.
include() {
    local first=$1 config=$2 team=$3
    local line="include = [\"${team/#"$HOME"\//\~/}\"]"
    if [ ! -e "$config" ]; then
        (umask 077 && cat >"$config" <<EOF
# Your own agent-cli settings. They win over the team's, which install.sh
# replaces on every run in
#   $team
# A key here replaces the team's, and an entry with the same name
# ([[sql.connection]] name = "...") changes only the keys it sets. The
# team's logins come from Key Vault; a credential set here replaces the
# team's for that entry. \`agent-cli config\` shows what is read.
[core]
$line
EOF
        )
        say "wrote $config (0600), including the team's config"
        return 0
    fi
    if grep -Eq '^[[:space:]]*include[[:space:]]*=' "$config"; then
        grep -qF "$(basename "$team")" "$config" ||
            say "$config has an include without the team's file; add \"$team\" to it"
        return 0
    fi
    if [ "$first" != 1 ]; then
        say "$config does not include the team's config; add this line under [core] in it:"
        say "  $line"
        return 0
    fi
    local new
    new=$(mktemp "$config.XXXXXX")
    if grep -Eq '^[[:space:]]*\[[[:space:]]*['"'"'"]?core['"'"'"]?[[:space:]]*\][[:space:]]*(#.*)?$' "$config"; then
        LINE="$line" awk '
            !done && /^[[:space:]]*\[[[:space:]]*['"'"'"]?core['"'"'"]?[[:space:]]*\][[:space:]]*(#.*)?$/ { print; print ENVIRON["LINE"]; done = 1; next }
            { print }' "$config" >"$new"
    elif grep -Eq '^[[:space:]]*core[[:space:]]*[.=]' "$config"; then
        rm -f "$new"
        say "$config sets [core] without a [core] header; add this line to it: $line"
        return 0
    else
        LINE="$line" awk '
            !done && /^[[:space:]]*\[/ { print "[core]"; print ENVIRON["LINE"]; print ""; done = 1 }
            { print }
            END { if (!done) { print ""; print "[core]"; print ENVIRON["LINE"] } }' "$config" >"$new"
    fi
    cp -p "$config" "$config.bak"
    chmod 600 "$config.bak" "$new"
    mv -f "$new" "$config"
    say "added [core] $line to $config (the old one is $config.bak)"
}

# ~/.local/bin on PATH in every shell file a terminal, an IDE or an agent's
# shell reads: ~/.profile (login shells), ~/.bashrc (WSL's terminals and
# non-login shells), ~/.zshrc when zsh is used.
path_files() {
    local bin_dir=$1 file line
    # shellcheck disable=SC2016 # $HOME and $PATH are the shell file's to expand
    line='export PATH="$HOME/'"${bin_dir#"$HOME"/}"':$PATH"'
    [[ $bin_dir == "$HOME"/* ]] || line="export PATH=\"$bin_dir:\$PATH\""
    local files=("$HOME/.profile" "$HOME/.bashrc")
    if [ -e "$HOME/.zshrc" ] || [ "$(basename "${SHELL:-}")" = zsh ]; then
        files+=("$HOME/.zshrc")
    fi
    for file in "${files[@]}"; do
        if grep -qsF "$PATH_MARK" "$file" || grep -qs '\.local/bin' "$file"; then
            continue
        fi
        printf '\n%s\n%s\n' "$PATH_MARK" "$line" >>"$file"
        say "added ~/.local/bin to PATH in $file"
    done
    case ":$PATH:" in
        *":$bin_dir:"*) ;;
        *) say "for this terminal, run:  $line" ;;
    esac
}

# Every other agent-cli on PATH, which a shell finds before (or instead of)
# this one: a `cargo install` in ~/.cargo/bin is the usual one.
shadows() {
    local bin=$1 dir dirs found=() other
    IFS=: read -r -a dirs <<<"$PATH"
    for dir in "${dirs[@]}"; do
        [ -n "$dir" ] && [ -f "$dir/agent-cli" ] && [ -x "$dir/agent-cli" ] || continue
        [ "$dir/agent-cli" -ef "$bin" ] && break
        found+=("$dir/agent-cli")
    done
    # rustup's line in ~/.bashrc can put ~/.cargo/bin first in a new shell.
    other=$HOME/.cargo/bin/agent-cli
    if [ -e "$other" ] && ! [ "$other" -ef "$bin" ] && [[ " ${found[*]-} " != *" $other "* ]]; then
        found+=("$other")
    fi
    for other in "${found[@]}"; do
        warn "$other is another agent-cli, which a shell may run instead of $bin: remove it (cargo uninstall agent-cli, or rm $other)"
    done
}

main() {
    [ "$(uname -s)-$(uname -m)" = Linux-x86_64 ] || die "agent-cli is built for Linux on x86_64 (WSL Ubuntu), not $(uname -s) $(uname -m)"
    local base=${AGENT_CLI_RELEASES:-$RELEASES_DEFAULT}
    base=${base%/}
    tmp=$(mktemp -d)
    trap 'rm -rf "${tmp:?}"' EXIT

    local version=${AGENT_CLI_VERSION:-latest}
    version=${version#v}
    if [ "$version" = latest ]; then
        version=$(fetch "$base/latest/VERSION") || die "cannot read $base/latest/VERSION; is AGENT_CLI_RELEASES right, and the network (and HTTPS_PROXY) up?"
    fi
    say "agent-cli $version from $base"

    # The binary: checked, then moved into place in one step, so a running
    # agent-cli is never half-written.
    (cd "$tmp" && fetch -O "$base/$version/$TARBALL.sha256") || die "there is no agent-cli $version at $base"
    (cd "$tmp" && fetch -O "$base/$version/$TARBALL" && sha256sum -c --quiet "$TARBALL.sha256") ||
        die "the download of $base/$version/$TARBALL failed or does not match its .sha256"
    tar -xzf "$tmp/$TARBALL" -C "$tmp" agent-cli
    local bin_dir=$HOME/.local/bin
    mkdir -p "$bin_dir"
    install -m 0755 "$tmp/agent-cli" "$bin_dir/.agent-cli.new"
    mv -f "$bin_dir/.agent-cli.new" "$bin_dir/agent-cli"
    local bin=$bin_dir/agent-cli
    say "installed $bin"

    local config_dir=${XDG_CONFIG_HOME:-$HOME/.config}/agent-cli
    local config=${AGENT_CLI_CONFIG:-$config_dir/config.toml}
    local team=$config_dir/team.toml first=0
    mkdir -p "$config_dir" "$(dirname "$config")"
    [ -e "$team" ] || first=1
    fetch -o "$tmp/team.toml" "$base/$version/team.toml" || die "cannot download $base/$version/team.toml"
    install -m 0600 "$tmp/team.toml" "$team"
    say "wrote $team"
    include "$first" "$config" "$team"

    path_files "$bin_dir"
    shadows "$bin"

    if [ "${AGENT_CLI_NO_ORACLE:-}" = 1 ]; then
        say "skipping Oracle Instant Client (AGENT_CLI_NO_ORACLE=1); Oracle connections need it"
    else
        packages || warn "apt did not install unzip, patchelf and libaio; Oracle connections wait for them (rerun install.sh, or AGENT_CLI_NO_ORACLE=1 to skip)"
        oracle "$base" || warn "Oracle Instant Client is not installed; everything but Oracle connections works"
        sqlnet "$config_dir/oracle"
    fi

    if [ "${AGENT_CLI_NO_INIT:-}" = 1 ]; then
        say "done; run \`agent-cli init\` to sign in and check every service"
        return 0
    fi
    say "agent-cli init: the network, your az login, the team's logins, the clusters, then doctor"
    # init's rows go to stdout, its summary and hints to stderr: the summary
    # is what a person reads here, and `agent-cli init` shows the rows again.
    if has_tty && [ -t 2 ]; then
        PATH="$bin_dir:$PATH" "$bin" init </dev/tty >/dev/null || true
    else
        PATH="$bin_dir:$PATH" "$bin" init --non-interactive >/dev/null || true
    fi
    say "done. To point your agents at agent-cli: agent-cli init --install-agent-rules"
}

# Sourced with AGENT_CLI_INSTALL_LIB=1 (scripts/install-test.sh), only the
# functions are defined.
if [ -z "${AGENT_CLI_INSTALL_LIB:-}" ]; then
    main "$@"
fi
