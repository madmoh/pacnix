{ config, lib, ... }:
let
  inherit (lib) mkOption types;
  denied = [ "/usr/" "/nix/" "/home/" "/proc/" "/sys/" "/dev/" "/run/" "/tmp/" "/var/lib/pacman/" "/var/lib/pacnix/" ];
  kinds = "text, source, target and packageFile";
  allowed = path: lib.hasPrefix "/" path && !(lib.hasSuffix "/" path) && (lib.hasPrefix "/usr/local/" path || !(lib.any (p: lib.hasPrefix p path) denied));
in
{
  options.files = mkOption {
    default = { };
    description = "Regular files and symbolic links outside home directories, by absolute path. pacnix writes them with atomic replace.";
    type = types.attrsOf (types.submodule {
      options = {
        text = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Content of the file, exactly as written, without an added newline. Set one of ${kinds}.";
        };
        source = mkOption {
          type = types.nullOr types.path;
          default = null;
          description = "File that supplies the content. Set one of ${kinds}.";
        };
        target = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "/usr/share/zoneinfo/Europe/Berlin";
          description = "Target of a symbolic link. Set one of ${kinds}. Mode, user and group do not apply.";
        };
        packageFile = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "/usr/share/refind/refind_x64.efi";
          description = "File of an installed package that supplies the content. A pacman hook writes the file again when the package changes. Set one of ${kinds}.";
        };
        desktopEntry = mkOption {
          type = types.nullOr types.unspecified;
          default = null;
          internal = true;
          description = "The changes of desktopOverrides to the content of packageFile.";
        };
        mode = mkOption {
          type = types.nullOr (types.strMatching "0?[0-7]{3,4}");
          default = "0644";
          description = "Mode of the file. null: the file system gives the mode and the owner, for example vfat through its mount options.";
        };
        user = mkOption {
          type = types.str;
          default = "root";
        };
        group = mkOption {
          type = types.str;
          default = "root";
        };
      };
    });
  };
  options.triggers = mkOption {
    default = { };
    description = "Commands that pacnix runs after a change to a managed file. A path that ends with a slash matches all files below it.";
    example = { mkinitcpio = { paths = [ "/etc/mkinitcpio.conf.d/" ]; command = "mkinitcpio -P"; }; };
    type = types.attrsOf (types.submodule {
      options = {
        paths = mkOption { type = types.listOf types.str; };
        command = mkOption { type = types.str; };
      };
    });
  };
  config.assertions = lib.concatLists (lib.mapAttrsToList (path: f: [
    {
      assertion = lib.count (v: v != null) [ f.text f.source f.target f.packageFile ] == 1;
      message = "files.\"${path}\": set exactly one of ${kinds}.";
    }
    {
      assertion = f.packageFile == null || builtins.match "/(usr|opt)/[^\n]*[^/\n]" f.packageFile != null && !(lib.hasPrefix "/usr/local/" f.packageFile);
      message = "files.\"${path}\".packageFile: use the absolute path of a file of a package in /usr or /opt.";
    }
    {
      assertion = allowed path;
      message = "files.\"${path}\": use an absolute file path outside ${toString denied} (/usr/local is permitted).";
    }
  ]) config.files);
}
