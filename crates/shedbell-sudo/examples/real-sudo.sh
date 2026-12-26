#!/usr/bin/env bash
# Arch Linux, no root. Test the distribution's sudo, installer and plugin in a disposable root.
# Requires a subuid/subgid range and a separate test daemon with no real phone registered.
# cargo build --release -p shedbell-sudo --lib --example e2e
# bash crates/shedbell-sudo/examples/real-sudo.sh <local port> <tailnet ip:port>
set -euo pipefail
[[ $EUID != 0 && $# == 2 ]] || { echo "Run as a normal user with <local port> <tailnet ip:port>." >&2; exit 1; }
scratch=$(mktemp -d /var/tmp/shedbell-test.XXXXXX)
trap 'rm -rf "$scratch"' EXIT
target/release/examples/e2e setup "$1" "$2" "$scratch" > "$scratch/line"
target/release/examples/e2e setup "$1" "$2" "$scratch/second" > "$scratch/second-line"

# All mounts disappear before the outer shell removes the files.
unshare --map-auto --map-root-user --mount --fork bash -s -- "$scratch" "$1" "$2" "$(id -un)" <<'NAMESPACE'
set -euo pipefail
# The test user must be able to traverse the simulated root inside the private scratch directory.
umask 022
scratch=$1 port=$2 phone=$3 user=$4
root=$scratch/root
mkdir -p "$root"
mount --bind "$root" "$root"
(
    cd "$root"
    mkdir -p etc/{sudoers.d,pam.d} usr/{lib,bin,local/lib} var/{db,log,tmp} run dev tmp home root scripts target/release
    ln -s usr/lib lib; ln -s usr/lib lib64; ln -s usr/bin bin
    mount --bind /usr/lib usr/lib
    mount -o remount,bind,ro usr/lib
    for d in null urandom; do touch "dev/$d"; mount --bind "/dev/$d" "dev/$d"; done
    cp -L /usr/bin/{id,sudo,visudo,bash,setpriv,env,cat,grep,cp,install,chmod,stat,unshare,mount,awk,cmp,rm,mv,mktemp,mkdir,flock} usr/bin/
    chmod 4755 usr/bin/sudo
    mkdir -p "home/$user"; chown 1000:1000 "home/$user"; chmod 1777 tmp
    printf 'root:x:0:0:root:/root:/bin/bash\n%s:x:1000:1000::/home/%s:/bin/bash\n' "$user" "$user" >etc/passwd
    printf 'root:x:0:\n%s:x:1000:\nwheel:x:998:\n' "$user" >etc/group
    # No valid password in the sandbox. Without the tested rule, sudo -n must fail.
    printf 'auth required pam_deny.so\naccount required pam_permit.so\nsession required pam_permit.so\n' >etc/pam.d/sudo
    printf 'root ALL=(ALL:ALL) ALL\n%s ALL=(ALL:ALL) ALL\n@includedir /etc/sudoers.d\n' "$user" >etc/sudoers
    chmod 0440 etc/sudoers
    echo '# Existing local policy' >etc/sudo.conf
)
cp scripts/sudo-setup.sh "$root/scripts/"
cp target/release/libshedbell_sudo.so "$root/target/release/"
key=$(cat "$scratch/line")
second=$(cat "$scratch/second-line")
plugin=$root/usr/local/lib/shedbell/shedbell_sudo.so
keys=$root/etc/shedbell/sudo-keys
rule=$root/etc/sudoers.d/50-shedbell
conf=$root/etc/sudo.conf
cp "$conf" "$scratch/original"
installer=(chroot "$root" /bin/bash scripts/sudo-setup.sh)
invoke=(chroot "$root" /usr/bin/setpriv --reuid=1000 --regid=1000 --clear-groups
        env -i PATH=/usr/bin SUDO_EDITOR=/usr/bin/cat TERM=xterm LANG=C.UTF-8 sudo -n)
expected=(/usr/bin/id -u)

# Check the reason, the phone's exit status and the actual statement, not just sudo's exit code.
expect() {
    local want=$1 pattern=$2 reply=$3 pid='' output status=0
    shift 3
    if [[ $reply != - ]]; then
        target/release/examples/e2e answer "$phone" "${device:-$scratch}" "$reply" >"$scratch/shown" &
        pid=$!
    fi
    output=$(timeout 20 "$@" 2>&1) || status=$?
    if [[ -n $pid ]]; then
        wait "$pid"
        python3 -I - "$scratch/shown" "$user" "${expected[@]}" <<'PY'
import json,sys
s=json.load(open(sys.argv[1]))
assert s['user']==sys.argv[2] and s['runas']=='root', s
assert s['command']==sys.argv[3] and s['argv']==sys.argv[3:], s
PY
    fi
    if [[ $pattern == uid=0 && ${output##*$'\n'} == 0 ]]; then output=uid=0; fi
    if [[ $status != "$want" || $output != *"$pattern"* ]]; then
        printf 'FAIL: expected %s and "%s", got %s\n%s\n' "$want" "$pattern" "$status" "$output" >&2
        exit 1
    fi
    printf 'ok: %s\n' "$pattern"
}

expect 1 'password is required' - "${invoke[@]}" /usr/bin/id -u </dev/null
expect 1 'Invalid account' - "${installer[@]}" enable "ALL ${key#* }" "$port"
expect 1 'declined on the iPhone' decline "${installer[@]}" enable "$key" "$port"
[[ ! -e $rule && ! -e $plugin && ! -e $keys ]]
cmp "$scratch/original" "$conf"

# Fail the last validation only after the rule has reached the live fixture.
mv "$root/usr/bin/visudo" "$root/usr/bin/real-visudo"
echo policy > "$root/run/marker"
ln "$root/run/marker" "$root/etc/sudoers.d/.marker"
cat > "$root/usr/bin/visudo" <<'STUB'
#!/bin/bash
if [[ /etc/sudoers.d/.marker -ef /run/marker && -e /etc/sudoers.d/50-shedbell ]]; then
    echo 'simulated final check failure' >&2
    exit 1
fi
exec /usr/bin/real-visudo "$@"
STUB
chmod +x "$root/usr/bin/visudo"
expect 1 'simulated final check failure' approve "${installer[@]}" enable "$key" "$port"
[[ ! -e $rule && ! -e $plugin && ! -e $keys ]]
cmp "$scratch/original" "$conf"
mv "$root/usr/bin/real-visudo" "$root/usr/bin/visudo"
expect 1 'password is required' - "${invoke[@]}" /usr/bin/id -u </dev/null

expect 0 'sudo enabled' approve "${installer[@]}" enable "$key" "$port"
expect 0 'Shedbell sudo approval plugin' - chroot "$root" /usr/bin/sudo -V
expect 0 uid=0 approve "${invoke[@]}" /usr/bin/id -u </dev/null
expect 1 'declined on the iPhone' decline "${invoke[@]}" /usr/bin/id -u </dev/null
expect 0 uid=0 approve "${invoke[@]}" HOME=/tmp/h /usr/bin/id -u </dev/null
grep -Fq '"HOME=/tmp/h"' "$scratch/shown"
expect 1 'standard input' - "${invoke[@]}" /usr/bin/id -u < "$scratch/line"
printf 'unreviewed' | expect 1 'standard input' - "${invoke[@]}" /usr/bin/id -u
python3 -I - "${invoke[@]}" /usr/bin/id -u <<'PY'
import pty, subprocess, sys
master, terminal = pty.openpty()
p = subprocess.run(sys.argv[1:], stdin=terminal, capture_output=True, timeout=10)
assert p.returncode == 1 and b'standard input' in p.stderr, p
print("ok: terminal input refused")
PY
expect 1 'show this kind of sudo' - "${invoke[@]}" -g wheel /usr/bin/id </dev/null
expect 1 'show this kind of sudo' - "${invoke[@]}" -e /etc/passwd </dev/null

cp "$root/usr/bin/id" "$root/usr/bin/mutable"
chown 1000:1000 "$root/usr/bin/mutable"
cp "$root/usr/bin/id" "$root/usr/bin/writable"
chmod g+w "$root/usr/bin/writable"
cp "$root/usr/bin/id" "$root/tmp/id"
ln -s /usr/bin/id "$root/tmp/link"
ln -s /tmp/id "$root/usr/bin/link"
for path in /usr/bin/mutable /usr/bin/writable /tmp/id /tmp/link /usr/bin/link; do
    expect 1 'controlled only by root' - "${invoke[@]}" "$path" -u </dev/null
done
printf 'exec /usr/bin/id -u\n' > "$root/tmp/user.sh"
chown 1000:1000 "$root/tmp/user.sh"
ln -s bash "$root/usr/bin/sh"
expect 1 'root-controlled script' - "${invoke[@]}" /usr/bin/bash /tmp/user.sh </dev/null
expect 1 'root-controlled script' - "${invoke[@]}" /bin/sh -e /tmp/user.sh </dev/null
cp "$root/tmp/user.sh" "$root/usr/bin/check.sh"
expected=(/usr/bin/bash /usr/bin/check.sh)
expect 0 uid=0 approve "${invoke[@]}" "${expected[@]}" </dev/null
expected=(/usr/bin/bash -c 'exec /usr/bin/id -u')
expect 0 uid=0 approve "${invoke[@]}" "${expected[@]}" </dev/null
expected=(/usr/bin/id -u)
# An interrupted or mismatched reconfiguration must leave the existing gate intact.
expect 1 'Existing setup differs' - "${installer[@]}" enable "$key" 9
expect 0 'sudo enabled' approve "${installer[@]}" enable "$key" "$port"
[[ $(grep -c '^Plugin shedbell_approval' "$conf") == 1 && $(cat "$keys") == "$key" ]]
printf '%s invalid invalid\n' "$user" >> "$keys"
expect 1 'combined key list failed validation' - "${installer[@]}" enable "$key" "$port"
cp "$scratch/line" "$keys"
expect 1 "answer doesn't match" approve "${installer[@]}" enable "$second" "$port"
[[ $(cat "$keys") == "$key" ]]
device=$scratch/second expect 1 'declined on the iPhone' decline "${installer[@]}" enable "$second" "$port"
[[ $(cat "$keys") == "$key" ]]
device=$scratch/second expect 0 'sudo enabled' approve "${installer[@]}" enable "$second" "$port"
[[ $(cat "$keys") == "$key"$'\n'"$second" ]]
expect 0 uid=0 approve "${invoke[@]}" /usr/bin/id -u </dev/null
device=$scratch/second expect 0 uid=0 approve "${invoke[@]}" /usr/bin/id -u </dev/null
sed -i "s/port=$port/port=9/" "$conf"
expect 1 "Shedbell isn't running" - "${invoke[@]}" /usr/bin/id -u </dev/null
sed -i "s/port=9/port=$port/" "$conf"
chmod 0666 "$keys"
expect 1 'key list must' - "${invoke[@]}" /usr/bin/id -u </dev/null
chmod 0600 "$keys"
: >"$keys"
expect 1 'no iPhone key' - "${invoke[@]}" /usr/bin/id -u </dev/null
rm "$plugin"
expect 1 'shedbell_sudo.so' - "${invoke[@]}" /usr/bin/id -u </dev/null
chmod 0666 "$keys"
expect 0 'sudo disabled' - "${installer[@]}" disable "$user"
[[ ! -e $rule && ! -e $keys ]]
cmp "$scratch/original" "$conf"
expect 1 'password is required' - "${invoke[@]}" /usr/bin/id -u </dev/null
NAMESPACE
