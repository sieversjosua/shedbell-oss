#!/usr/bin/env bash
# Run from a trusted checkout as root. The user's daemon cannot install anything.
set -euo pipefail
export PATH=/usr/bin:/usr/sbin:/bin:/sbin LC_ALL=C
umask 077
die() { echo "Shedbell: $*" >&2; exit 1; }
[[ $EUID == 0 ]] || die 'Run from an independent root shell.'
[[ ${1-} == enable && $# == 3 || ${1-} == disable && $# == 2 ]] ||
    die "Usage: $0 enable 'user credential public-key' port | disable user"
user=${2%% *}
# A name that is also a sudoers alias (especially ALL) must never get this rule.
[[ $user =~ ^[a-zA-Z_][a-zA-Z0-9_-]*$ && $user =~ [a-z] ]] || die 'Invalid account.'
exec 9>/run/shedbell-sudo.lock
flock -n 9 || die 'Another setup is running.'

conf=/etc/sudo.conf
rule=/etc/sudoers.d/50-shedbell
keys=/etc/shedbell/sudo-keys
plugin=/usr/local/lib/shedbell/shedbell_sudo.so
defaults="Defaults:$user !authenticate"
prefix="Plugin shedbell_approval $plugin users=$user port="

trusted() {
    if [[ -L $1 || $(stat -c %u "$1") != 0 ]] || (( (8#$(stat -c %a "$1") & 022) != 0 )); then
        die "Expected a root-controlled path: $1"
    fi
}
trusted /etc
trusted /etc/sudoers.d
if [[ -e $rule || -L $rule ]]; then
    trusted "$rule"
    [[ -f $rule && $(cat "$rule") == "$defaults" ]] || die "Refusing to overwrite an unrelated $rule."
fi
if [[ $1 == disable ]]; then
    [[ $2 == "$user" ]] || die 'Expected an account name.'
    # Even a broken plugin, key list or sudo.conf must not stop recovery.
    rm -f "$rule"
fi
[[ -f $conf ]] || die "Missing $conf."
trusted "$conf"
current=$(awk 'tolower($1) == "plugin" && $2 == "shedbell_approval"' "$conf")

# Publish by rename on the destination filesystem. A dot in a staging name keeps sudoers from loading it.
publish() {
    local tmp
    tmp=$(mktemp "$2.XXXXXX") || return 1
    if ! install -o root -g root -m "$3" "$1" "$tmp" || ! mv -fT "$tmp" "$2"; then
        rm -f "$tmp"
        return 1
    fi
}

work=$(mktemp -d /etc/.shedbell-sudo.XXXXXX)
activating=false
cleanup() {
    if $activating; then
        # The password rule must go first. If that fails, leave the plugin in place.
        if ! rm -f "$rule" || ! publish "$work/original" "$conf" "$mode" || ! rm -f "$keys" "$plugin"; then
            echo 'Restore sudo manually from the independent root shell.' >&2
        fi
    fi
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
mode=$(stat -c %a "$conf")
cp "$conf" "$work/original"

if [[ $1 == disable ]]; then
    [[ -n $current ]] || { visudo -c; exit; }
    [[ $current == "$prefix"* && ${current#"$prefix"} =~ ^[0-9]+$ ]] ||
        die "Password rule removed. Inspect the nonstandard plugin line in $conf manually."
    awk -v line="$current" '$0 != line' "$conf" > "$work/disabled"
    publish "$work/disabled" "$conf" "$mode"
    visudo -c
    for dir in /usr /usr/local /usr/local/lib "${plugin%/*}" "${keys%/*}"; do
        if [[ -e $dir || -L $dir ]]; then trusted "$dir"; fi
    done
    if [[ -e $keys || -L $keys ]]; then
        if [[ ! -f $keys || -L $keys ]] || ! awk -v user="$user" 'NF && $1 !~ /^#/ && $1 != user {exit 1}' "$keys"; then
            die "Password rule removed. Inspect the nonstandard key list at $keys manually."
        fi
    fi
    rm -f "$keys" "$plugin"
    echo "Shedbell sudo disabled for $user."
    exit
fi

uid=$(id -u "$user") || die 'Unknown account.'
[[ $uid != 0 && $2 =~ ^$user\ [a-zA-Z0-9+/]{43}=\ [a-zA-Z0-9+/]{86}==$ ]] || die 'Invalid key line.'
[[ $3 =~ ^[1-9][0-9]{0,4}$ && $3 -le 65535 ]] || die 'Invalid daemon port.'
line=$prefix$3
source_plugin=target/release/libshedbell_sudo.so
[[ -f $source_plugin ]] || die 'Build shedbell-sudo in release mode first.'
for dir in /usr /usr/local /usr/local/lib; do trusted "$dir"; done
for path in "${keys%/*}" "$keys" "${plugin%/*}" "$plugin"; do
    if [[ -e $path || -L $path ]]; then trusted "$path"; fi
done
if [[ -n $current ]]; then
    if [[ $current != "$line" || ! -f $keys || ! -f $rule ]] || ! cmp -s "$source_plugin" "$plugin"; then
        die 'Existing setup differs. Check the user, port, key list and plugin before making changes.'
    fi
    cp "$keys" "$work/original-keys"
    # Validate the resulting list even when the new key is already installed.
    awk -v user="$user" -v line="$2" '
        BEGIN { split(line, field) }
        NF && $1 !~ /^#/ {
            if ($1 != user || seen[$2]++ || ++n > 16) exit 1
            if ($2 == field[2] && $0 != line) exit 1
        }
        1
        END {
            if (!seen[field[2]]) {
                if (n >= 16) exit 1
                print line
            }
        }
    ' "$work/original-keys" > "$work/combined" || die 'Check the account, duplicate credentials and 16-key limit.'
else
    [[ ! -e $rule && ! -e $keys && ! -e $plugin ]] || die 'Existing Shedbell files need manual review.'
fi
visudo -c
mkdir -p "${keys%/*}" "${plugin%/*}" "$work/keys" "$work/lib"
cp -a /etc/sudoers.d "$work/rules"
if [[ -z $current ]]; then
    awk -v line="$line" '1; END {print line}' "$conf" > "$work/conf"
else
    cp "$conf" "$work/conf"
fi
printf '%s\n' "$defaults" > "$work/rules/50-shedbell"
chmod 0440 "$work/rules/50-shedbell"
install -m 0644 "$source_plugin" "$work/lib/shedbell_sudo.so"
printf '%s\n' "$2" > "$work/new-key"

# Exercise the installed sudo and the actual policy in a private mount namespace. Only the new
# credential may pass the positive check. Nothing under /etc or /usr is switched on by the test.
unshare --mount --propagation private /usr/bin/bash -s -- "$work" "$user" <<'PROBE'
    set -euo pipefail
    work=$1 user=$2
    mount --bind "$work/conf" /etc/sudo.conf
    mount --bind "$work/rules" /etc/sudoers.d
    mount --bind "$work/keys" /etc/shedbell
    mount --bind "$work/lib" /usr/local/lib/shedbell
    cd /
    : > /etc/shedbell/sudo-keys
    visudo -c </dev/null
    sudo -V </dev/null | grep -F "Shedbell sudo approval plugin"
    probe() {
        setpriv --reuid="$user" --regid="$(id -g "$user")" --init-groups --reset-env \
            /usr/bin/sudo -kn /usr/bin/id -u
    }
    if refusal=$(probe </dev/null 2>&1) || [[ $refusal != *"no iPhone key for you"* ]]; then
        echo "The missing-key check failed. No changes were activated." >&2
        exit 1
    fi
    if [[ -f $work/combined ]]; then
        # The plugin parses the entire proposed list before it rejects the empty pipe.
        cp "$work/combined" /etc/shedbell/sudo-keys
        if refusal=$(: | probe 2>&1) || [[ $refusal != *"standard input"* ]]; then
            echo "The combined key list failed validation." >&2
            exit 1
        fi
    fi
    cp "$work/new-key" /etc/shedbell/sudo-keys
    echo "Approve /usr/bin/id -u on the new iPhone to test the key."
    result=$(probe </dev/null)
    [[ $result == 0 ]]
PROBE

cmp -s "$conf" "$work/original" || die "$conf changed during setup."
if [[ -n $current ]]; then
    cmp -s "$keys" "$work/original-keys" || die "$keys changed during setup."
    if ! cmp -s "$work/combined" "$work/original-keys"; then
        publish "$work/combined" "$keys" 0600
    fi
else
    [[ ! -e $rule && ! -e $keys && ! -e $plugin ]] || die 'Shedbell files changed during setup.'
    activating=true
    publish "$work/lib/shedbell_sudo.so" "$plugin" 0644
    publish "$work/new-key" "$keys" 0600
    publish "$work/conf" "$conf" "$mode"
    sudo -V | grep -F "Shedbell sudo approval plugin"
    publish "$work/rules/50-shedbell" "$rule" 0440
    visudo -c
    activating=false
fi
echo "Shedbell sudo enabled for $user. Try sudo id -u </dev/null."
