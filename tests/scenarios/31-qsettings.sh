#!/usr/bin/env bash
# Scenario 31: selected settings in INI files of QSettings. QSettings of Qt reads
# and writes the files between the applies: the other settings keep their lines
# and types, a file that Qt writes again is no change, and the original values
# come back without the declaration.
size=(4 3072 1)
source "$(dirname "$0")/../lib.sh"
fresh "$h" "$cache/base-20261101.620452.qcow2"
file=.config/demo/demo.ini
state=.local/state/demo/demo.ini

step "Qt writes a file with its types"
on "$h" 'sudo pacman -S --noconfirm --needed qt6-base >/dev/null 2>&1 && cat >qt.cpp && g++ -fPIC $(pkg-config --cflags Qt6Core) qt.cpp $(pkg-config --libs Qt6Core) -o qt' <<'E2'
#include <QtCore>
int main(int, char** argv)
{
    QSettings s(argv[2], QSettings::IniFormat);
    const QString verb = argv[1];
    if (verb == "make") {
        s.setValue("Top", 1);
        s.setValue("GUI/Theme", "light, old");
        s.setValue("GUI/Geometry", QByteArray("\x01\x00\xff\";", 5));
        s.setValue("GUI/Size", QSize(3, 4));
        s.setValue("GUI/When", QDate(2026, 11, 12));
        s.setValue("GUI/Name", QString::fromUtf8("é;日"));
        s.setValue("GUI/List", QStringList{"a", "b,c", ""});
    } else if (verb == "set") {
        s.setValue(QString(argv[3]), QString(argv[4]));
    } else if (verb == "check") {
        const bool other = s.value("GUI/Geometry").toByteArray() == QByteArray("\x01\x00\xff\";", 5) && s.value("GUI/Size").toSize() == QSize(3, 4)
            && s.value("GUI/When").toDate() == QDate(2026, 11, 12) && s.value("GUI/Name").toString() == QString::fromUtf8("é;日")
            && s.value("GUI/List").toStringList() == QStringList{"a", "b,c", ""};
        const bool set = s.value("Top").toBool() && s.value("GUI/Theme").toString() == "dark; new" && s.value("Generator/Excluded").toString() == "#$%&*-"
            && s.value("Generator/Separator").toString() == " " && s.value("Generator/Length").toInt() == 16 && s.value("Generator/Ratio").toDouble() == 2.5
            && s.value("Generator/At").toString() == "@x" && s.value("Generator/Empty").isValid() && s.value("Generator/Words").toStringList() == QStringList{"x, y", "z"}
            && s.value("A b/c/d").toBool() && !s.contains("Old");
        return other && set && s.status() == QSettings::NoError ? 0 : 1;
    }
    s.sync();
    return s.status();
}
E2
on "$h" "./qt make $file && ./qt set $file Old gone && cp $file before.ini && printf '; a comment\n' >>$file && cp $file original.ini"

step "set the declared keys and keep the others"
config='{ home.qsettings.arch = {
  "'$file'".settings = {
    Top = true; Old = null; "GUI/Theme" = "dark; new"; "A b/c/d" = true;
    "Generator/Excluded" = "#$%&*-"; "Generator/Separator" = " "; "Generator/Length" = 16; "Generator/Ratio" = 2.5;
    "Generator/At" = "@x"; "Generator/Empty" = ""; "Generator/Words" = [ "x, y" "z" ];
  };
  "'$state'".settings."Security/QuickUnlock" = true;
}; }'
scenario "$h" "$config"
out=$(plan "$h")
has "$out" "Changing Qt settings file /home/arch/$file (pacnix keeps the original settings)" || { echo "$out"; fail "missing adoption notice"; }
has "$out" "Creating Qt settings file /home/arch/$state" || fail "missing state file"
check "$h" "cmp $file original.ini && test ! -e $state" "the plan wrote files"
apply "$h" --no-upgrade
check "$h" "cp $file copy.ini && ./qt check copy.ini" "Qt does not read the declared or the other settings"
check "$h" "grep -qx '; a comment' $file && ! grep -vxFf $file before.ini | grep -v '^Top=\|^Theme=\|^Old='" "another line changed"
check "$h" "test \"\$(cat $state)\" = \"\$(printf '[Security]\nQuickUnlock=true')\" && test \$(stat -c %a:%U $state) = 600:arch" "the state file is wrong"
stamp=$(on "$h" "stat -c '%i %y' $file")
empty_plan "$h"
apply "$h" --no-upgrade
[[ $stamp == "$(on "$h" "stat -c '%i %y' $file")" ]] || fail "a no-op rewrote the file"
out=$(pacnix "$h" audit </dev/null)
if audit_has "$out" paths "/home/arch/$file"; then fail "the audit lists the declared file"; fi

step "Qt writes the file again, and apply repairs only the declared keys"
on "$h" "./qt set $file App/Own 7"
empty_plan "$h"
on "$h" "./qt set $file Generator/Length 99"
apply "$h" --no-upgrade
check "$h" "cp $file copy.ini && ./qt check copy.ini && grep -qx Own=7 $file" "the drift stays or the application setting is gone"

step "without the declaration, the original values come back"
on "$h" "./qt set $file Generator/Ratio 9"
scenario "$h" ''
out=$(plan "$h")
has "$out" "Changing Qt settings file /home/arch/$file (restoring the original settings)" || { echo "$out"; fail "missing restore notice"; }
apply "$h" --no-upgrade
on "$h" "./qt set before.ini App/Own 7 && ./qt set before.ini Generator/Ratio 9 && ./qt set $file App/Own 7"
check "$h" "diff <(sort before.ini) <(sort $file) && test ! -e $state" "the original settings did not come back"
empty_plan "$h"

step "refuse a damaged file, a conflict and a bad key"
scenario "$h" "$config"
on "$h" "printf '[GUI]\nOther=\"private-value\n' >$file"
if out=$(plan "$h"); then fail "a damaged file is accepted"; fi
if has "$out" private-value; then fail "file content in the error"; fi
on "$h" "rm $file"
scenario "$h" '{ home.toml.arch."a.ini".settings.x = 1; home.qsettings.arch."a.ini".settings.x = 1; }'
if plan "$h"; then fail "two declarations accepted"; fi
scenario "$h" '{ home.qsettings.arch."a.ini".settings."A//b" = 1; }'
if plan "$h"; then fail "an empty key part accepted"; fi
pass
