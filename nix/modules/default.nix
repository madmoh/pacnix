{ lib, ... }:
{
  imports = [ ./packages.nix ./files.nix ./units.nix ./state.nix ./arch.nix ./users.nix ./filesystems.nix ./boot.nix ./system.nix ./notes.nix ];
  options = {
    assertions = lib.mkOption {
      type = lib.types.listOf lib.types.unspecified;
      internal = true;
      default = [ ];
    };
    # The warnings of the module system, for example of a renamed option: apply and audit show them.
    warnings = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      internal = true;
      default = [ ];
    };
    home.toml = lib.mkOption {
      default = { };
      description = "Selected settings in writable TOML files, by user and path relative to the home directory.";
      type = lib.types.attrsOf (lib.types.attrsOf (lib.types.submodule {
        options = {
          settings = lib.mkOption {
            type = lib.types.attrsOf lib.types.anything;
            description = "Set values by key. Use null to remove a key. Use pacnix.lib.tomlDefault value to set a missing field. Apply keeps the other values, the comments and the layout. Without the declaration, a value that pacnix set goes back to the value from before pacnix, or goes away.";
          };
          arrayKeys = lib.mkOption {
            type = lib.types.attrsOf lib.types.str;
            default = { };
            description = "Unique string field for each top-level array of tables. Other arrays are complete values.";
          };
        };
      }));
    };
    home.users = lib.mkOption {
      type = lib.types.attrsOf lib.types.deferredModule;
      default = { };
      description = "Home Manager modules, by user name. pacnix activates them after the system step. home.packages must stay empty.";
    };
  };
}
