#!/usr/bin/env bash
size=(2 2048 1)
source "$(dirname "$0")/../lib.sh"
fresh "$h" "$cache/base-20261101.620452.qcow2"

step "resolve user checks after setup on the first apply"
on "$h" 'sudo useradd -m offline && test ! -S /run/user/$(id -u offline)/bus && test -S /run/user/$(id -u)/bus'
conditional='{ tomlCheck, ... }: {
  installNotes = {
    ready = {
      check = { user = "arch"; command = [ "/usr/bin/test" "-e" "ready" ]; };
      action = [ "/usr/bin/touch" "ready" ];
    };
    present = {
      message = "Add the account.";
      check = { user = "arch"; command = [ "/usr/bin/test" "-e" "present" ]; };
    };
    error = {
      message = "Check the account.";
      check = { user = "arch"; command = [ "/usr/bin/test" "x" "-eq" "y" ]; };
    };
    offline = {
      message = "Start a session.";
      check = { user = "offline"; command = [ "/usr/bin/true" ]; };
    };
  };
  home.toml.offline."offline.toml".settings.enabled = tomlCheck "offline";
  home.toml.arch."checks.toml" = {
    arrayKeys.accounts = "id";
    settings = {
      ready = tomlCheck "ready";
      accounts = [
        { id = "one"; enabled = tomlCheck "present"; }
        { id = "two"; enabled = tomlCheck "ready"; }
        { id = "three"; enabled = tomlCheck "error"; }
      ];
    };
  };
}'
on "$h" 'printf "[[accounts]]\nid = \"one\"\nenabled = true\nextra = 42\n" >checks.toml'
scenario "$h" "$conditional"
out=$(plan "$h")
has "$out" "After setup, pacnix checks /home/arch/checks.toml" || fail "missing conditional plan"
check "$h" 'test ! -e ready && grep -q "enabled = true" checks.toml' "plan ran setup or changed the file"
apply "$h" --no-upgrade
verify_checks() {
	on "$h" "python - $1" <<'PY'
import pathlib, sys, tomllib
data = tomllib.loads(pathlib.Path("checks.toml").read_text())
assert data == dict(ready=True, accounts=[
    dict(id="one", enabled=sys.argv[1] == "true", extra=42),
    dict(id="two", enabled=True),
    dict(id="three", enabled=False),
]), data
PY
}
verify_checks false
check "$h" 'sudo grep -qx "enabled = false" /home/offline/offline.toml' "enabled without a user bus"
step "refresh checks on the same generation"
generation=$(on "$h" "readlink -f /nix/var/nix/profiles/pacnix")
on "$h" 'touch present'
plan "$h"
verify_checks false
apply "$h" --no-upgrade
verify_checks true
stamp=$(on "$h" "stat -c '%i %y' checks.toml")
apply "$h" --no-upgrade
[[ $stamp == "$(on "$h" "stat -c '%i %y' checks.toml")" ]] || fail "rewrote unchanged check results"
on "$h" 'rm present'
apply "$h" --no-upgrade
verify_checks false
[[ $generation == "$(on "$h" "readlink -f /nix/var/nix/profiles/pacnix")" ]] || fail "checks changed the generation"
scenario "$h" "${conditional/tomlCheck \"present\"/tomlCheck \"offline\"}"
if plan "$h"; then fail "accepted a check for another user"; fi
scenario "$h" "${conditional/tomlCheck \"present\"/tomlCheck \"unknown\"}"
if plan "$h"; then fail "accepted an unknown check"; fi
scenario "$h" ''
apply "$h" --no-upgrade
check "$h" 'grep -q "enabled = true" checks.toml && grep -q "extra = 42" checks.toml' "lost original settings"

step "adopt selected fields and append rows"
file=.config/demo/profiles.toml
on "$h" "mkdir -p .config/demo && cat >$file" <<'TOML'
[[accounts]]
email = "extra"
[[accounts]]
email = "b"
name = "Original"
link = "previous"
[accounts.options]
enabled = false
[[accounts.signatures]]
text = "keep"
[[accounts]]
email = "a"
TOML
config='{ home.toml.arch = {
  ".config/demo/profiles.toml" = {
    arrayKeys.accounts = "email";
    settings.accounts = [
      { email = "a"; name = "First"; }
      { email = "b"; name = "Second"; link = null; options.enabled = true; }
      { email = "d"; name = "New"; }
      { email = "c"; name = "Another"; }
    ];
  };
  ".config/prefs/settings.toml".settings = { privacy.remote = false; sizes = [ 1 2 2.5 ]; };
}; }'
scenario "$h" "$config"
out=$(plan "$h")
has "$out" 'keeps the original settings' || fail "missing adoption notice"
check "$h" "grep -q Original $file && test ! -e .config/prefs/settings.toml" "the plan wrote files"
apply "$h" --no-upgrade
on "$h" 'python -' <<'PY'
import os, pathlib, tomllib
def read(path):
    p = pathlib.Path(path)
    assert p.stat().st_uid == os.getuid() and p.stat().st_mode & 0o777 == 0o600
    return tomllib.loads(p.read_text())
a = read(".config/demo/profiles.toml")["accounts"]
assert [r["email"] for r in a] == ["extra", "b", "a", "d", "c"]
assert a[1] == dict(email="b", name="Second", options=dict(enabled=True), signatures=[dict(text="keep")])
assert read(".config/prefs/settings.toml") == dict(privacy=dict(remote=False), sizes=[1, 2, 2.5])
PY
on "$h" "touch .config/demo/unmanaged"
out=$(pacnix "$h" audit </dev/null)
audit_has "$out" paths /home/arch/.config/demo/unmanaged || fail "audit missed a sibling"
if audit_has "$out" paths "/home/arch/$file"; then fail "audit listed the declared file"; fi
check "$h" 'sudo grep -rq Original /var/lib/pacnix/toml' "missing original"
refute "$h" 'sudo grep -rq signatures /var/lib/pacnix/toml' "application data in the record"
step "preserve application edits and repair drift"
on "$h" "echo 'app = true' >>$file; chmod 644 $file; sed -i s/Second/Changed/ $file"
apply "$h" --no-upgrade
check "$h" "grep -q Second $file && test \$(stat -c %a $file) = 600" "drift remains"
stamp=$(on "$h" "stat -c '%i %y' $file")
empty_plan "$h"
apply "$h" --no-upgrade
[[ $stamp == "$(on "$h" "stat -c '%i %y' $file")" ]] || fail "a no-op rewrote the file"
step "remove one field and then release the files"
scenario "$h" "${config/link = null;/}"
apply "$h" --no-upgrade
check "$h" "grep -q previous $file" "missing original field"
on "$h" "sed -i s/First/Edited/ $file"
scenario "$h" ''
apply "$h" --no-upgrade
on "$h" 'python -' <<'PY'
import pathlib, tomllib
a = tomllib.loads(pathlib.Path(".config/demo/profiles.toml").read_text())["accounts"]
assert a == [dict(email="extra"), dict(email="b", name="Original", link="previous", options=dict(enabled=False), signatures=[dict(text="keep")]), dict(email="a", name="Edited"), dict(email="c", app=True)]
assert not pathlib.Path(".config/prefs/settings.toml").exists()
PY
empty_plan "$h"
step "reject ambiguous identities, invalid TOML and unsafe paths before changes"
scenario "$h" "$config"
on "$h" "printf '\\n[[accounts]]\\nemail = \"a\"\\n' >>$file"
if plan "$h"; then fail "duplicate identity accepted"; fi
on "$h" "echo '[invalid-private-value' >$file"
if out=$(plan "$h"); then fail "invalid TOML accepted"; fi
if has "$out" invalid-private-value; then fail "file content in the error"; fi
on "$h" "mv $file saved && ln -s ~/saved $file"
if plan "$h"; then fail "symbolic link accepted"; fi
scenario "$h" '{ home.toml.arch."../outside".settings.flag = true; }'
if plan "$h"; then fail "path traversal accepted"; fi
scenario "$h" '{ home.toml.arch = { "a".settings.flag = true; "a/b".settings.flag = false; }; }'
if plan "$h"; then fail "overlapping declarations accepted"; fi
scenario "$h" '{ home.users.arch.home.file."test.toml".text = "x = 1"; home.toml.arch."test.toml".settings.x = 2; }'
if out=$(plan "$h"); then fail "Home Manager conflict accepted"; fi
has "$out" "conflicts with a Home Manager file" || fail "wrong conflict error"
pass
