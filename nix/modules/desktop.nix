# Changes to the desktop entries of packages. Each compiles to a file in
# /usr/local/share/applications, which has priority over the entry of the package.
{ config, lib, ... }:
let
  inherit (lib) mkOption types;
  cfg = config.desktopOverrides;
  directory = "/usr/local/share/applications";
  keys = types.attrsOf (types.nullOr (types.oneOf [ types.str types.bool types.int ]));
  text = lib.mapAttrs (_: v: if lib.isBool v then lib.boolToString v else if v == null then null else toString v);
  groups = o: [ o.settings ] ++ lib.attrValues o.actions;
in
{
  options.desktopOverrides = mkOption {
    default = { };
    example = { mpv = { settings.NoDisplay = true; }; };
    description = "Changes to desktop entries of packages, by desktop file ID without .desktop. pacnix keeps the other keys and actions of the package and follows its updates. An entry without its package has no effect.";
    type = types.attrsOf (types.submodule {
      options = {
        settings = mkOption { type = keys; default = { }; description = "Keys of the group Desktop Entry, with values as in the file. null removes a key. A declared Exec also sets DBusActivatable to false, because D-Bus activation does not use Exec."; };
        actions = mkOption { type = types.attrsOf keys; default = { }; example = { new-window.Exec = "foo --new-window"; }; description = "Keys of the actions of the package, by action ID. An action that the package does not have stays absent."; };
      };
    });
  };
  config = lib.mkIf (cfg != { }) {
    assertions = lib.concatLists (lib.mapAttrsToList (id: o: [
      { assertion = builtins.match "[A-Za-z0-9_.@+-]+" id != null; message = "desktopOverrides.\"${id}\": use the name of the desktop file without .desktop."; }
      {
        assertion = lib.all (g: lib.all (k: builtins.match "[A-Za-z0-9-]+(\\[[A-Za-z0-9_.@-]+])?" k != null) (lib.attrNames g)) (groups o);
        message = "desktopOverrides.\"${id}\": use names of keys as in the desktop file, for example Name or Name[de].";
      }
      {
        assertion = lib.all (g: lib.all (v: !(lib.isString v && lib.hasInfix "\n" v)) (lib.attrValues g)) (groups o);
        message = "desktopOverrides.\"${id}\": a value has one line. Use \\n in the value for a line break.";
      }
    ]) cfg);
    files = lib.mapAttrs' (id: o: lib.nameValuePair "${directory}/${id}.desktop" {
      packageFile = "/usr/share/applications/${id}.desktop";
      desktopEntry = {
        settings = lib.optionalAttrs (lib.any (g: (g.Exec or null) != null) (groups o)) { DBusActivatable = "false"; } // text o.settings;
        actions = lib.mapAttrs (_: text) o.actions;
      };
    }) cfg;
    # As the pacman hook of desktop-file-utils does for /usr/share/applications.
    triggers.desktopOverrides = {
      paths = [ "${directory}/" ];
      command = "if ls ${directory}/*.desktop >/dev/null 2>&1; then ! command -v update-desktop-database >/dev/null || update-desktop-database ${directory}; "
        + "else rm -f ${directory}/mimeinfo.cache ${directory}/intent.cache; test ! -d ${directory} || rmdir --ignore-fail-on-non-empty ${directory}; fi";
    };
    claims.desktop-overrides.system = [ "${directory}/mimeinfo.cache" "${directory}/intent.cache" ];
  };
}
