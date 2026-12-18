#!/usr/bin/env bash
size=(2 2048 1)
source "$(dirname "$0")/../lib.sh"
fresh "$h" "$cache/base-20261101.620452.qcow2"

step "convert managed fields to defaults"
on "$h" 'cat >defaults.toml' <<'TOML'
[[accounts]]
id = "existing"
enabled = true
[accounts.oauth_settings]
client = "original"
TOML
scenario "$h" '{
  home.toml.arch."defaults.toml" = {
    arrayKeys.accounts = "id";
    settings.accounts = map (id: {
      inherit id;
      enabled = false;
      oauth_settings.client = "managed";
    }) [ "existing" "created" "missing" ];
  };
}'
apply "$h" --no-upgrade
on "$h" 'cat >defaults.toml' <<'TOML'
[[accounts]]
id = "existing"
enabled = false
[accounts.oauth_settings]
client = "local"
token = "private-data"
[[accounts]]
id = "created"
enabled = false
[accounts.oauth_settings]
client = "managed"
[[accounts]]
id = "missing"
TOML
defaults='{ tomlDefault, ... }: {
  home.toml.arch."defaults.toml" = {
    arrayKeys.accounts = "id";
    settings = {
      active = tomlDefault false;
      accounts = map (id: {
        inherit id;
        enabled = tomlDefault true;
        oauth_settings = tomlDefault { client = "initial"; scope = "read"; };
      }) [ "existing" "created" "missing" "fresh" ];
    };
  };
}'
scenario "$h" "$defaults"
apply "$h" --no-upgrade
on "$h" 'python -' <<'PY'
import pathlib, tomllib
data = tomllib.loads(pathlib.Path("defaults.toml").read_text())
assert data == dict(active=False, accounts=[
    dict(id="existing", enabled=False, oauth_settings=dict(client="local", token="private-data")),
    dict(id="created", enabled=False, oauth_settings=dict(client="managed")),
    *(dict(id=i, enabled=True, oauth_settings=dict(client="initial", scope="read")) for i in ("missing", "fresh")),
]), data
PY
refute "$h" 'sudo grep -rE "private-data|original|local" /var/lib/pacnix/toml' "saved local settings or kept old originals"
step "keep edits and initialize missing values on reapply"
on "$h" 'sed -i -e "/^active =/d" -e "0,/enabled = true/s//enabled = false/" -e "0,/initial/s//edited/" defaults.toml'
scenario "$h" "${defaults/initial/revised}"
apply "$h" --no-upgrade
check "$h" 'grep -qx "active = false" defaults.toml && grep -q initial defaults.toml' "lost a default"
stamp=$(on "$h" "stat -c '%i %y' defaults.toml")
empty_plan "$h"
apply "$h" --no-upgrade
[[ $stamp == "$(on "$h" "stat -c '%i %y' defaults.toml")" ]] || fail "rewrote defaults"
scenario "$h" ''
out=$(plan "$h")
has "$out" 'Changing TOML file /home/arch/defaults.toml (removing the settings that pacnix made)' || fail "wrong release notice"
apply "$h" --no-upgrade
on "$h" 'python -' <<'PY'
import pathlib, tomllib
data = tomllib.loads(pathlib.Path("defaults.toml").read_text())
assert data == dict(accounts=[
    dict(id="existing", enabled=False, oauth_settings=dict(client="local", token="private-data")),
    dict(id="missing", enabled=False, oauth_settings=dict(client="edited", scope="read")),
]), data
PY

step "adopt selected fields and append rows"
file=.config/demo/profiles.toml
on "$h" "mkdir -p .config/demo && cat >$file" <<'TOML'
# The accounts of the demo.
[[accounts]]
email = "extra" # first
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
check "$h" "grep -qx '# The accounts of the demo.' $file && grep -qx 'email = \"extra\" # first' $file" "lost the comments"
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
out=$(plan "$h")
has "$out" "Changing TOML file /home/arch/$file (restoring the original settings)" || fail "missing restore notice"
apply "$h" --no-upgrade
check "$h" "grep -q previous $file" "missing original field"
on "$h" "sed -i s/First/Edited/ $file"
scenario "$h" '{ home.toml.arch."hylki.toml".settings.read_mark = "delay"; }'
out=$(plan "$h")
has "$out" "Changing TOML file /home/arch/$file (restoring the original settings)" || fail "missing release notice"
apply "$h" --no-upgrade
on "$h" "echo 'theme = \"dark\"' >>hylki.toml"
scenario "$h" ''
out=$(plan "$h")
has "$out" 'Changing TOML file /home/arch/hylki.toml (removing the settings that pacnix made)' || fail "wrong release notice"
apply "$h" --no-upgrade
check "$h" "test \"\$(cat hylki.toml)\" = 'theme = \"dark\"'" "the application default did not return"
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
