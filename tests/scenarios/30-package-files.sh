#!/usr/bin/env bash
# Scenario 30: files that follow a package file. One apply builds a package and
# writes its changed desktop entry and the copy of its EFI binary. The pacman
# hook follows an upgrade, an installation and a removal without pacnix apply. A
# file of the user comes back when the application goes. The hook and the plan
# refuse an EFI system partition that is not mounted or is a different device.
# The package and its declarations leave in one apply, a changed file stays, and
# the uninstall leaves no hook that needs pacnix.
size=(4 3072 1)
source "$(dirname "$0")/../lib.sh"
fresh "$h" "$cache/base-20261101.620452.qcow2"
"$vm" blank "$h" 200M
entries=/usr/local/share/applications
efi=/efi/EFI/tool/tool.efi

# Writes the PKGBUILD of a version: package <name> <version> <desktop id> <directory>.
package() {
	on "$h" "rm -rf $4 && mkdir -p $4 && cat >$4/PKGBUILD" <<-EOF
		pkgname=$1
		pkgver=$2
		pkgrel=1
		arch=(any)
		package() {
		  install -Dm644 /dev/stdin "\$pkgdir/usr/share/applications/$3.desktop" <<'END'
		# Upstream $2
		[Desktop Entry]
		Type=Application
		Name=Tool $2
		Name[de]=Werkzeug
		Exec=tool %U
		TryExec=true
		Keywords=a;;b;
		MimeType=text/x-tool$2;
		Actions=new;old;

		[Desktop Action new]
		Name=New
		Exec=tool --new

		[Desktop Action old]
		Name=Old
		Exec=tool --old
		END
		  { cat /usr/lib/systemd/boot/efi/systemd-bootx64.efi; echo "$2"; } | install -Dm644 /dev/stdin "\$pkgdir/usr/share/$1/tool.efi"
		}
	EOF
}
# Builds and installs a version with pacman only.
install() {
	package "$@" /tmp/build
	on "$h" "cd /tmp/build && makepkg -df >/dev/null 2>&1 && sudo pacman -U --noconfirm $1-$2-*.pkg.tar.zst 2>&1"
}
# Fails unless the plan changes no file. The version of pacman differs from the
# declared PKGBUILD, thus the plan builds the package again.
no_file() {
	local out
	out=$(changes "$(plan "$h")" | grep -vx 'Build local package tool' || true)
	[[ -z $out ]] || { echo "$out"; fail "the plan has changes"; }
}
esp() { on "$h" "sudo mount -o umask=0077 /dev/vdb$1 /efi"; }

step "one apply installs the package and writes its files"
# The cloud image mounts its own EFI system partition at /efi on demand.
on "$h" 'sudo systemctl stop efi.automount; sudo umount -q /efi || true; for i in $(seq 30); do test -b /dev/vdb && break; sleep 1; done
	printf "label: gpt\n,90M,U\n,90M,U\n" | sudo sfdisk -q /dev/vdb && sudo udevadm settle
	sudo mkfs.fat -n TESTESP /dev/vdb1 >/dev/null && sudo mkfs.fat -n OTHER /dev/vdb2 >/dev/null && sudo mkdir -p /efi && sudo udevadm settle'
esp 1
root=$(on "$h" 'findmnt -no UUID,FSTYPE /')
package tool 1 org.demo.Tool /etc/pacnix/packages/tool
files='boot.loader.efi.efiSysMountPoint = "/efi";
  fileSystems."/" = { device = "UUID='${root% *}'"; fsType = "'${root#* }'"; };
  fileSystems."/efi" = { device = "LABEL=TESTESP"; fsType = "vfat"; options = [ "umask=0077" ]; };'
overrides='desktopOverrides."org.demo.Tool" = {
    settings = { Exec = "wrapped tool %U"; NoDisplay = true; TryExec = null; };
    actions.new.Exec = "wrapped tool --new";
    actions.absent.Exec = "never";
  };
  desktopOverrides.later.settings.NoDisplay = true;'
copy='files."'$efi'" = { packageFile = "/usr/share/tool/tool.efi"; mode = null; };'
config="{ packages.local.tool = ./packages/tool; $files $overrides $copy }"
scenario "$h" "$config"
out=$(plan "$h")
has "$out" "Creating file $efi (a copy of package file /usr/share/tool/tool.efi)" || { echo "$out"; fail "the plan does not show the copy"; }
if has "$out" later.desktop; then fail "the plan shows an entry without its package"; fi
out=$(apply "$h" --no-upgrade) || { echo "$out"; fail "the apply failed"; }
has "$out" "Creating file $entries/org.demo.Tool.desktop (package file /usr/share/applications/org.demo.Tool.desktop with the declared changes)" || { echo "$out"; fail "the apply does not show the entry"; }
# Fails unless the entry has the fields of the given version and the declared changes.
entry() {
	diff <(on "$h" "cat $entries/$2.desktop") - <<-EOF || fail "the entry $2 of version $1 is wrong"
		# Upstream $1
		[Desktop Entry]
		Type=Application
		Name=Tool $1
		Name[de]=Werkzeug
		Exec=wrapped tool %U
		Keywords=a;;b;
		MimeType=text/x-tool$1;
		Actions=new;old;
		DBusActivatable=false
		NoDisplay=true

		[Desktop Action new]
		Name=New
		Exec=wrapped tool --new

		[Desktop Action old]
		Name=Old
		Exec=tool --old
	EOF
}
entry 1 org.demo.Tool
check "$h" "sudo cmp $efi /usr/share/tool/tool.efi && test ! -e $entries/later.desktop" "the files are wrong"
empty_plan "$h"
out=$(pacnix "$h" audit </dev/null)
if has "$out" "$entries" || has "$out" "$efi"; then echo "$out"; fail "the audit shows the files"; fi

step "pacman upgrades the files, and a new application gets its entry"
out=$(install tool 2 org.demo.Tool) || { echo "$out"; fail "the upgrade failed"; }
entry 2 org.demo.Tool
check "$h" "sudo cmp $efi /usr/share/tool/tool.efi" "the copy did not follow the upgrade"
on "$h" "printf 'mine\n' | sudo tee $entries/later.desktop >/dev/null"
install other 1 later >/dev/null || fail "the installation failed"
check "$h" "grep -qx NoDisplay=true $entries/later.desktop && grep -qx 'Name=Tool 1' $entries/later.desktop" "the hook did not write the entry"
no_file
on "$h" 'sudo pacman -R --noconfirm other >/dev/null 2>&1'
check "$h" "test \"\$(cat $entries/later.desktop)\" = mine" "the file of the user did not come back"
on "$h" "sudo rm $entries/later.desktop"
no_file

step "the hook and the plan refuse a wrong EFI system partition"
on "$h" 'sudo umount /efi'
if out=$(install tool 3 org.demo.Tool); then :; fi
has "$out" "$efi stays as it is: /efi is not a mount point" || { echo "$out"; fail "the hook does not show the missing mount"; }
entry 3 org.demo.Tool
check "$h" 'test -z "$(sudo ls -A /efi)"' "the hook wrote below the mount point"
esp 2
if out=$(plan "$h"); then fail "a different device is accepted"; fi
has "$out" "/efi is not mounted from LABEL=TESTESP" || { echo "$out"; fail "wrong device error"; }
if out=$(on "$h" 'sudo pacnix refresh-package-files 2>&1'); then fail "the hook accepts a different device"; fi
check "$h" 'test -z "$(sudo ls -A /efi)"' "the hook wrote to a different device"
on "$h" 'sudo umount /efi' && esp 1
out=$(apply "$h" --no-upgrade) || { echo "$out"; fail "the apply failed"; }
has "$out" "Changing file $efi (a copy of package file /usr/share/tool/tool.efi)" || { echo "$out"; fail "the apply does not repair the copy"; }
check "$h" "sudo cmp $efi /usr/share/tool/tool.efi && test -z \"\$(sudo find /efi -name '*.pacnix-new')\"" "the copy is wrong"

step "a missing package file fails one step and keeps the old copy"
scenario "$h" "${config/share\/tool\/tool.efi/share\/tool\/absent.efi}"
rc=0
out=$(apply "$h" --no-upgrade) || rc=$?
((rc == 4)) || { echo "$out"; fail "the exit status is $rc, not 4"; }
has "$out" 'no installed package has the file /usr/share/tool/absent.efi' || { echo "$out"; fail "wrong error"; }
check "$h" "sudo cmp $efi /usr/share/tool/tool.efi" "the old copy is gone"

step "the package and its files leave in one apply"
scenario "$h" "$config"
apply "$h" --no-upgrade >/dev/null
scenario "$h" "{ $files }"
out=$(apply "$h" --no-upgrade) || { echo "$out"; fail "the removal failed"; }
check "$h" "! pacman -Q tool && sudo test ! -e /efi/EFI && test ! -e $entries && test ! -e /etc/pacman.d/hooks/95-pacnix-package-files.hook" "files stay after the removal"
check "$h" 'test "$(cat /var/lib/pacnix/package-files.json)" = "{}" && test -z "$(sudo find /var/lib/pacnix/originals -name "*.desktop" -o -name "*.efi")"' "the record is not empty"
empty_plan "$h"

step "a changed entry stays, and the uninstall removes the hook"
install tool 4 org.demo.Tool >/dev/null
scenario "$h" "{ $files $overrides }"
apply "$h" --no-upgrade >/dev/null
entry 4 org.demo.Tool
on "$h" "echo '# mine' | sudo tee -a $entries/org.demo.Tool.desktop >/dev/null"
scenario "$h" "{ $files }"
out=$(apply "$h" --no-upgrade)
has "$out" "Keeping file $entries/org.demo.Tool.desktop (it changed after the last apply)" || { echo "$out"; fail "the changed entry does not stay"; }
check "$h" "grep -qx '# mine' $entries/org.demo.Tool.desktop" "the changed entry is gone"
on "$h" "sudo rm $entries/org.demo.Tool.desktop"
scenario "$h" "{ $files $overrides }"
apply "$h" --no-upgrade >/dev/null
out=$(on "$h" 'echo k | pacnix uninstall 2>&1') || { echo "$out"; fail "the uninstall failed"; }
check "$h" "test ! -e /etc/pacman.d/hooks/95-pacnix-package-files.hook && test -e $entries/org.demo.Tool.desktop && ! pacman -Q pacnix" "the uninstall is wrong"
pass
