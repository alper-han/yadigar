{
  description = "Yadigar — private, session-first clipboard history for Wayland and X11";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = {
    self,
    nixpkgs,
  }: let
    systems = ["x86_64-linux" "aarch64-linux"];
    forAllSystems = function:
      builtins.listToAttrs (map (system: {
          name = system;
          value = function system;
        })
        systems);
    pkgsFor = system: import nixpkgs {inherit system;};
    manifest = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package;
    gtkInputs = pkgs: with pkgs; [glib gtk4 gtk4-layer-shell librsvg webp-pixbuf-loader];

    mkYadigar = pkgs: let
      lib = pkgs.lib;
      libc =
        if pkgs.stdenv.hostPlatform.isGnu
        then "glibc"
        else "other";
      flags =
        if lib.versionAtLeast pkgs.gtk4.version "4.18"
        then "gl,vulkan,threads"
        else "gl,vulkan";
      runtime = builtins.readFile ./data/runtime.sh + "\nyadigar_runtime ${libc} ${flags}";
      source = lib.fileset.toSource {
        root = ./.;
        fileset = lib.fileset.unions [./Cargo.toml ./Cargo.lock ./build.rs ./src ./data ./LICENSE-MIT ./LICENSE-APACHE ./NOTICE];
      };
    in
      pkgs.rustPlatform.buildRustPackage {
        pname = manifest.name;
        inherit (manifest) version;
        src = source;
        cargoLock.lockFile = ./Cargo.lock;
        nativeBuildInputs = with pkgs; [pkg-config (wrapGAppsHook4.override {makeWrapper = makeShellWrapper;}) glib];
        buildInputs = gtkInputs pkgs;
        doCheck = false;
        # For this small, mostly static panel, avoid retaining a GPU context
        # while hidden. An explicit renderer setting always wins.
        preFixup = ''
          gappsWrapperArgs+=(--run ${lib.escapeShellArg runtime})
        '';
        postInstall = ''
          install -Dm644 data/io.github.alper_han.yadigar.desktop \
            $out/share/applications/io.github.alper_han.yadigar.desktop
          install -Dm644 data/io.github.alper_han.yadigar.svg \
            $out/share/icons/hicolor/scalable/apps/io.github.alper_han.yadigar.svg
          install -Dm644 data/yadigar.service $out/lib/systemd/user/yadigar.service
          substituteInPlace $out/lib/systemd/user/yadigar.service --subst-var out
          install -Dm644 LICENSE-MIT LICENSE-APACHE NOTICE -t $out/share/doc/yadigar
        '';
        meta = {
          inherit (manifest) description;
          homepage = manifest.repository;
          license = with lib.licenses; [mit asl20];
          mainProgram = "yadigar";
          platforms = lib.platforms.linux;
        };
      };

    packages = forAllSystems (system: let
      yadigar = mkYadigar (pkgsFor system);
    in {
      inherit yadigar;
      default = yadigar;
    });

    devShells = forAllSystems (system: let
      pkgs = pkgsFor system;
    in {
      default = pkgs.mkShell {
        nativeBuildInputs = with pkgs; [rustc cargo rustfmt clippy pkg-config glib alejandra];
        buildInputs = gtkInputs pkgs;
        # Isolated test tools (tests/e2e.sh, tests/x11.sh, tests/keyring.sh).
        packages = with pkgs; [bubblewrap sway wl-clipboard grim xvfb xauth wayland-utils weston xwayland xclip crossmacro setxkbmap xwd ffmpeg-headless dbus gnome-keyring shellcheck desktop-file-utils (python3.withPackages (ps: [ps.python-xlib])) openssl jq patchelf zstd];
        shellHook = ''
          export RUST_BACKTRACE=1
        '';
      };
    });

    checks = forAllSystems (system: let
      pkgs = pkgsFor system;
    in {
      default = packages.${system}.yadigar.overrideAttrs (old: {
        pname = "yadigar-quality";
        # The quality check needs only the debug/test artifacts, not a second LTO build.
        dontBuild = true;
        installPhase = "mkdir -p $out";
        postInstall = "";
        doCheck = true;
        nativeBuildInputs = old.nativeBuildInputs ++ [pkgs.rustfmt pkgs.clippy];
        checkPhase = ''
          runHook preCheck
          cargo fmt --check
          cargo clippy --frozen --all-targets -- -D warnings
          cargo test --frozen
          runHook postCheck
        '';
      });
    });

    apps = forAllSystems (system: {
      default = {
        type = "app";
        program = "${packages.${system}.yadigar}/bin/yadigar";
        meta.description = "Yadigar clipboard history";
      };
    });

    homeManagerModule = {
      config,
      lib,
      pkgs,
      ...
    }: let
      cfg = config.programs.yadigar;
      exe = lib.getExe cfg.package;
      start = "${lib.escapeShellArg config.systemd.user.systemctlPath} --user start yadigar.service";
      launcher = pkgs.writeShellScriptBin "yadigar" ''
        set -e
        if [[ $# == 0 || ( $# == 1 && ( $1 == show || $1 == toggle ) ) ]]; then
          ${start}
          exec ${exe} --client "$@"
        elif [[ $# == 1 && $1 == daemon ]]; then
          exec ${start}
        fi
        exec ${exe} "$@"
      '';
      managed = pkgs.symlinkJoin {
        name = "yadigar-managed";
        paths = [launcher cfg.package];
        meta.mainProgram = "yadigar";
      };
      installed =
        if cfg.systemd.enable
        then managed
        else cfg.package;
    in {
      options.programs.yadigar = {
        enable = lib.mkEnableOption "Yadigar clipboard history";
        package = lib.mkOption {
          type = lib.types.package;
          default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
          defaultText = lib.literalExpression "yadigar.packages.\${system}.default";
          description = "The Yadigar package to use.";
        };
        settings = lib.mkOption {
          type = with lib.types; attrsOf (oneOf [str int]);
          default = {};
          example = {
            language = "tr";
            theme = "system";
            retention = 60;
          };
          description = ''
            Defaults written to {file}`~/.config/yadigar/config.ini` (section `[yadigar]`).
            Keys: `language` (system, ar, bn, en, es, fr, hi, id, pt, ru, tr, ur, zh),
            `theme` (system, dark, light),
            `theme_file` (absolute path), `retention` (0, 15, 60, 360, 1440 minutes).
            `keep_clipboard` (on, off: offer the last copy again when its app closes).
            Set `favorites = "session"` to prevent reading or writing saved favorites.
            Other choices made in the panel take precedence over defaults.
          '';
        };
        theme = lib.mkOption {
          type = lib.types.nullOr lib.types.lines;
          default = null;
          example = ":root { --yd-accent: #f5c2e7; }";
          description = "CSS written to {file}`~/.config/yadigar/theme.css`.";
        };
        autostart = lib.mkEnableOption "Yadigar via XDG desktop autostart instead of systemd";
        systemd.enable = lib.mkOption {
          type = lib.types.bool;
          default = config.systemd.user.enable && !cfg.autostart;
          defaultText = lib.literalExpression "config.systemd.user.enable && !config.programs.yadigar.autostart";
          description = "Manage Yadigar with the graphical session's systemd user service.";
        };
      };

      config = lib.mkIf cfg.enable {
        assertions = [
          {
            assertion = !cfg.systemd.enable || (config.systemd.user.enable && !cfg.autostart);
            message = "Yadigar's systemd integration requires systemd.user.enable and cannot be combined with XDG autostart.";
          }
        ];
        home.packages = [installed];
        xdg.configFile."autostart/io.github.alper_han.yadigar.desktop" = lib.mkIf cfg.autostart {
          text = ''
            [Desktop Entry]
            Type=Application
            Name=Yadigar
            Exec=${exe} daemon
            Terminal=false
          '';
        };
        xdg.configFile."yadigar/config.ini" = lib.mkIf (cfg.settings != {}) {
          text = lib.generators.toINI {} {yadigar = cfg.settings;};
        };
        xdg.configFile."yadigar/theme.css" = lib.mkIf (cfg.theme != null) {
          text = cfg.theme;
        };
        systemd.user.services.yadigar = lib.mkIf cfg.systemd.enable {
          Unit = {
            Description = "Yadigar clipboard history";
            PartOf = ["graphical-session.target"];
            After = ["graphical-session.target"];
          };
          Service = {
            Type = "dbus";
            BusName = "io.github.alper_han.yadigar";
            ExecStart = "${exe} daemon";
            Restart = "on-failure";
            RestartSec = 3;
            RestartPreventExitStatus = "3";
            UMask = "0077";
            NoNewPrivileges = true;
            MemorySwapMax = 0;
          };
          Install.WantedBy = ["graphical-session.target"];
        };
      };
    };

    formatters = forAllSystems (system: (pkgsFor system).alejandra);
  in {
    inherit packages devShells checks apps;
    overlays.default = final: _: {yadigar = mkYadigar final;};
    homeManagerModules.default = homeManagerModule;
    formatter = formatters;
  };
}
