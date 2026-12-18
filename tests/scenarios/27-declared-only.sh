#!/usr/bin/env bash
# Scenario 27: pacnix touches only what the configuration declares. On a used
# system (the cloud image, with a package that the user installed, an orphan
# and the units of the image), a configuration with one package gives a plan
# with only that package, and the apply changes nothing else. When the
# declaration goes, the package that pacnix installed goes, and the other
# packages and the orphan of before stay. A declared package that the user
# installed before stays when its declaration goes. A declared unit that pacnix
# enabled or disabled gets its state from before pacnix when its declaration
# goes, unless the user changed it after the apply; a declared unit that was
# enabled before stays enabled; the other units stay.
source "$(dirname "$0")/../lib.sh"
fresh $h "$cache/base-20261101.620452.qcow2"
on $h 'sudo pacman -S --noconfirm tree >/dev/null 2>&1 && sudo pacman -S --noconfirm --asdeps lsof >/dev/null 2>&1 && sudo touch /var/tmp/marker' || fail "the changes by hand failed"
# The state that the configuration does not declare: packages and their install reason, enabled units, and changed files in /etc and /boot.
state='pacman -Qq | grep -vx cowsay; echo ==; pacman -Qqe | grep -vx cowsay; echo ==; pacman -Qqdtt; echo ==; systemctl list-unit-files --state=enabled --no-legend | sort; echo ==; sudo find /etc /boot -newer /var/tmp/marker \( -type f -o -type l \) -not -path "/etc/pacnix*" -not -path /etc/ld.so.cache | sort'
before=$(on $h "$state")
# The test harness declares the host name.
host='{ lib, ... }: { networking.hostName = lib.mkForce null; }'
with() { scenario $h "{ lib, ... }: { networking.hostName = lib.mkForce null; $1 }"; }

step "a configuration with one package gives a plan with only that package"
with 'packages.repo = [ "cowsay" ];'
out=$(plan $h) || { echo "$out"; fail "plan failed"; }
[[ $(changes "$out") == "Install package cowsay" ]] || { echo "$out"; fail "the plan has more than the declared package"; }
out=$(apply $h --no-upgrade) || { echo "$out" | tail -20; fail "apply failed"; }
check $h 'pacman -Qqe cowsay' "the declared package is not installed"
[[ $before == "$(on $h "$state")" ]] || { diff <(echo "$before") <(on $h "$state"); fail "the apply changed what the configuration does not declare"; }
check $h 'test ! -e /etc/systemd/system-preset/00-pacnix.preset' "the apply wrote a preset file without declared units"
empty_plan $h

step "when the declaration goes, only what pacnix installed goes"
scenario $h "$host"
out=$(plan $h)
[[ $(changes "$out") == 'Remove package cowsay' ]] || { echo "$out"; fail "the plan does not remove only the package that pacnix installed"; }
apply $h --no-upgrade >/dev/null || fail "apply failed"
refute $h 'pacman -Q cowsay' "the package that pacnix installed stays"
[[ $before == "$(on $h "$state")" ]] || { diff <(echo "$before") <(on $h "$state"); fail "the removal changed what the configuration did not declare"; }
empty_plan $h

step "a package that the user installed stays when its declaration goes"
with 'packages.repo = [ "tree" ];'
empty_plan $h
apply $h --no-upgrade >/dev/null || fail "apply failed"
scenario $h "$host"
empty_plan $h
apply $h --no-upgrade >/dev/null || fail "apply failed"
check $h 'pacman -Qqe tree' "the package that the user installed is not explicitly installed"

step "a declared unit that pacnix enabled is disabled again when its declaration goes"
with 'units.enable = [ "fstrim.timer" ];'
out=$(plan $h)
[[ $(changes "$out") == "Enable and start unit fstrim.timer" ]] || { echo "$out"; fail "the plan has more than the declared unit"; }
apply $h --no-upgrade >/dev/null || fail "apply failed"
check $h 'systemctl is-enabled fstrim.timer' "the declared unit is not enabled"
scenario $h "$host"
out=$(plan $h)
[[ $(changes "$out") == "Disable and stop unit fstrim.timer (the state before pacnix)" ]] || { echo "$out"; fail "the plan does not give the unit its earlier state"; }
apply $h --no-upgrade >/dev/null || fail "apply failed"
[[ $before == "$(on $h "$state")" ]] || { diff <(echo "$before") <(on $h "$state"); fail "the unit changes changed what the configuration did not declare"; }
empty_plan $h

step "a unit that the user enabled before is enabled again when its disable declaration goes"
on $h 'sudo systemctl enable --now fstrim.timer' >/dev/null 2>&1 || fail "the enable by hand failed"
with 'units.disable = [ "fstrim.timer" ];'
apply $h --no-upgrade >/dev/null || fail "apply failed"
refute $h 'systemctl is-enabled fstrim.timer' "the declared unit is not disabled"
scenario $h "$host"
out=$(plan $h)
[[ $(changes "$out") == "Enable and start unit fstrim.timer (the state before pacnix)" ]] || { echo "$out"; fail "the plan does not give the unit its earlier state"; }
apply $h --no-upgrade >/dev/null || fail "apply failed"
check $h 'systemctl is-enabled fstrim.timer && systemctl is-active fstrim.timer' "the unit did not get its earlier state"
empty_plan $h

step "a unit that the user changed after the apply stays as it is when its declaration goes"
with 'units.disable = [ "fstrim.timer" ];'
apply $h --no-upgrade >/dev/null || fail "apply failed"
on $h 'sudo systemctl enable fstrim.timer' >/dev/null 2>&1 || fail "the enable by hand failed"
scenario $h "$host"
empty_plan $h
apply $h --no-upgrade >/dev/null || fail "apply failed"
check $h 'systemctl is-enabled fstrim.timer' "the change of the user did not stay"
on $h 'sudo systemctl disable --now fstrim.timer' >/dev/null 2>&1 || fail "the disable by hand failed"

step "a declared unit that was enabled before stays enabled when its declaration goes"
with 'units.enable = [ "sshd.service" ];'
empty_plan $h
apply $h --no-upgrade >/dev/null || fail "apply failed"
scenario $h "$host"
empty_plan $h
apply $h --no-upgrade >/dev/null || fail "apply failed"
check $h 'systemctl is-enabled sshd.service' "the unit that was enabled before is not enabled"
[[ $before == "$(on $h "$state")" ]] || { diff <(echo "$before") <(on $h "$state"); fail "the declaration of an enabled unit changed the system"; }
pass
