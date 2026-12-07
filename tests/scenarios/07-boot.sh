#!/usr/bin/env bash
# Scenario 7: boot.kernelParams for GRUB, and mkinitcpio settings through a
# drop-in, which the trigger initramfs builds, a reboot, and the reverse when
# the feature goes. Setup that needs the new command line waits for a reboot.
# Independent setup continues and its failures still show.
source "$(dirname "$0")/../lib.sh"
fresh $h
apply $h >/dev/null || fail "first apply failed"
step "declare the drop-ins"
scenario "$h" "$(cat <<'EOF'
{
  features.boot = { enable = true; cmdline = "pacnix.test=1 mitigations=auto"; compression = "xz"; };
  files."/usr/local/bin/setup-boot-check" = {
    mode = "0755";
    text = ''
      #!/usr/bin/sh
      test -f "$HOME/setup-boot" && exit 0
      grep -Fqw pacnix.test=1 /proc/cmdline && exit 1
      grep -Fqw pacnix.test=1 /etc/default/grub.d/pacnix.cfg && exit 75
      exit 2
    '';
  };
  installNotes = {
    boot = {
      check = { user = "arch"; command = [ "/usr/local/bin/setup-boot-check" ]; rebootExitStatus = 75; };
      action = [ "/usr/bin/touch" "setup-boot" ];
    };
    dependent = {
      after = [ "boot" ];
      check = { user = "arch"; command = [ "/usr/bin/test" "-f" "setup-dependent" ]; };
      action = [ "/usr/bin/touch" "setup-dependent" ];
    };
    independent = {
      check = { user = "arch"; command = [ "/usr/bin/test" "-f" "setup-independent" ]; };
      action = [ "/usr/bin/touch" "setup-independent" ];
    };
    unrelated = {
      check = { user = "arch"; command = [ "/usr/bin/test" "-f" "setup-fixed" ]; rebootExitStatus = 75; };
      action = [ "/usr/bin/sh" "-c" "exit 75" ];
    };
  };
}
EOF
)"
out=$(plan $h)
has "$out" 'Run trigger loader: grub-install --target=i386-pc /dev/vda && grub-mkconfig -o /boot/grub/grub.cfg' || { echo "$out"; fail "the plan does not run grub-mkconfig"; }
changes "$out" | grep -q '^Run trigger initramfs: ' || fail "the plan does not run mkinitcpio"
rc=0
out=$(apply "$h") || rc=$?
((rc == 4)) || { echo "$out"; fail "apply with a failed action did not exit with status 4"; }
has "$out" 'Setup action unrelated: the action ended with exit status 75.' || fail "apply hid the unrelated failure"
has "$out" 'Setup steps boot, dependent wait for a reboot.' || fail "apply did not show the deferred setup steps"
check "$h" 'test -f ~/setup-independent' "independent setup did not run"
refute "$h" 'test -e ~/setup-boot || test -e ~/setup-dependent' "setup ran before the reboot"
has "$out" '• Reboot to use the changes: /boot/initramfs-linux.img changed after the boot' || { echo "$out"; fail "apply does not tell to reboot"; }
check $h 'sudo grep -q "pacnix.test=1" /boot/grub/grub.cfg' "grub.cfg does not have the parameter"
check $h 'sudo lsinitcpio -a /boot/initramfs-linux.img 2>/dev/null | grep -q "Compressed with: xz"' "the initramfs is not xz compressed"
out=$(pacnix "$h" audit)
has "$out" '• Reboot necessary: /boot/initramfs-linux.img changed after the boot' || fail "audit does not show that a reboot is necessary"
has "$out" 'Setup steps boot, dependent wait for a reboot.' || fail "audit does not show the deferred setup steps"
on "$h" 'touch ~/setup-fixed'
rc=0
out=$(apply "$h" --no-upgrade) || rc=$?
((rc == 5)) || { echo "$out"; fail "apply with a pending reboot did not exit with status 5"; }
has "$out" 'Setup steps boot, dependent wait for a reboot.' || fail "apply forgot the deferred setup steps"
refute "$h" 'test -e ~/setup-boot || test -e ~/setup-dependent' "setup ran on a repeat apply before the reboot"
step "reboot"
"$vm" reboot $h
check $h 'grep -q "pacnix.test=1" /proc/cmdline' "the booted kernel does not have the parameter"
out=$(pacnix "$h" audit)
has "$out" 'Reboot necessary' && fail "audit shows a reboot after the reboot"
has "$out" 'Run pacnix apply --no-upgrade to check setup after the reboot (boot, dependent).' || fail "audit forgot setup after the reboot"
out=$(apply "$h" --no-upgrade) || { echo "$out"; fail "apply after the reboot failed"; }
check "$h" 'test -f ~/setup-boot && test -f ~/setup-dependent' "setup did not resume after the reboot"
out=$(apply "$h" --no-upgrade) || { echo "$out"; fail "no-op apply after setup failed"; }
has "$out" 'Apply done. No changes. Exit status 0.' || fail "setup ran again after success"
out=$(pacnix "$h" audit)
has "$out" 'check setup after the reboot' && fail "audit shows setup that finished"
check $h 'test "$(systemctl is-system-running)" = running' "the system is not healthy after the reboot"
empty_plan $h
step "remove the drop-ins"
scenario $h ''
apply $h >/dev/null || fail "apply failed"
refute $h 'sudo grep -q "pacnix.test=1" /boot/grub/grub.cfg' "grub.cfg still has the parameter"
refute $h 'sudo lsinitcpio -a /boot/initramfs-linux.img 2>/dev/null | grep -q "Compressed with: xz"' "the initramfs is still xz compressed"
"$vm" reboot $h
refute $h 'grep -q "pacnix.test=1" /proc/cmdline' "the booted kernel still has the parameter"
empty_plan $h
pass
