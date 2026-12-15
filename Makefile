# Koyo developer and install targets.
#
#   make dev             run Koyo with cargo (debug build)
#   make install-deps    install build prerequisites for the host OS
#   make install         build release and install for the host OS
#   make install-linux   build release and install under PREFIX (default ~/.local)
#   make install-windows build release and install under %LOCALAPPDATA%\Programs\Koyo
#   make build-release   build the release binary only
#
# Use PREFIX=/usr/local make install-linux to change the Linux install prefix.
# Use SUDO="" make install-deps-linux when running as root without sudo.

PREFIX ?= $(HOME)/.local
SUDO ?= sudo

ifeq ($(OS),Windows_NT)
SHELL := cmd.exe
.SHELLFLAGS := /C
INSTALL_TARGET := install-windows
DEPS_TARGET := install-deps-windows
else
UNAME_S := $(shell uname -s 2>/dev/null)
ifeq ($(UNAME_S),Linux)
INSTALL_TARGET := install-linux
DEPS_TARGET := install-deps-linux
else
INSTALL_TARGET := install-unsupported
DEPS_TARGET := install-deps-unsupported
endif
endif

.DEFAULT_GOAL := help

.PHONY: help dev build-release install install-linux install-windows install-unsupported \
	install-deps install-deps-linux install-deps-windows install-deps-unsupported

help:
	@echo Koyo targets:
	@echo   dev              Run Koyo in development with cargo run -p koyo
	@echo   build-release    Build the release binary
	@echo   install-deps     Install build prerequisites for this OS
	@echo   install          Build release and install for this OS
	@echo   install-linux    Install under PREFIX, default ~/.local
	@echo   install-windows  Install under LOCALAPPDATA\Programs\Koyo

dev:
	cargo run -p koyo

build-release:
	cargo build --release --locked -p koyo

install-deps: $(DEPS_TARGET)

install-deps-linux:
	@SUDO="$(SUDO)"; if [ "$$(id -u)" -eq 0 ]; then SUDO=""; fi; \
	if command -v apt-get >/dev/null 2>&1; then \
		$$SUDO apt-get update; \
		$$SUDO apt-get install -y build-essential libxkbcommon-dev libxkbcommon-x11-dev libx11-xcb-dev libwayland-dev libxcb1-dev mold curl ca-certificates; \
	elif command -v dnf >/dev/null 2>&1; then \
		$$SUDO dnf install -y gcc gcc-c++ make libxkbcommon-devel libxkbcommon-x11-devel libX11-xcb-devel wayland-devel libxcb-devel mold curl ca-certificates; \
	elif command -v pacman >/dev/null 2>&1; then \
		$$SUDO pacman -S --needed --noconfirm base-devel libxkbcommon libxkbcommon-x11 libx11 libxcb wayland mold curl ca-certificates; \
	else \
		echo "Unsupported package manager. Install these manually:"; \
		echo "  build-essential (or gcc/make), libxkbcommon-dev, libxkbcommon-x11-dev, libx11-xcb-dev, libwayland-dev, libxcb1-dev, mold"; \
		exit 1; \
	fi
	@if ! command -v cargo >/dev/null 2>&1; then \
		echo "Installing Rust via rustup..."; \
		curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y; \
		echo "Rust installed. Restart your shell or run: . \"$$HOME/.cargo/env\""; \
	else \
		echo "Rust found: $$(cargo --version)"; \
	fi

install-deps-windows:
	@where winget >NUL 2>&1 || (echo winget is required to install prerequisites automatically. & echo Install Rust from https://rustup.rs and Visual Studio Build Tools with the Desktop development with C++ workload. & exit /b 1)
	@where rustup >NUL 2>&1 || winget install --id Rustlang.Rustup -e --accept-source-agreements --accept-package-agreements
	@"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 >NUL 2>&1 || winget install --id Microsoft.VisualStudio.2022.BuildTools -e --accept-source-agreements --accept-package-agreements --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
	@echo Prerequisites installed. Restart your terminal so PATH changes take effect.

install-deps-unsupported:
	@echo Automatic dependency install is supported on Linux and Windows.
	@echo On macOS run: xcode-select --install, then install Rust from https://rustup.rs
	@exit 1

install: $(INSTALL_TARGET)

install-linux: build-release
	@install -d "$(DESTDIR)$(PREFIX)/bin" "$(DESTDIR)$(PREFIX)/share/applications" "$(DESTDIR)$(PREFIX)/share/icons/hicolor/256x256/apps"
	@install -m 755 target/release/koyo "$(DESTDIR)$(PREFIX)/bin/koyo"
	@sed 's|^Exec=.*|Exec="$(PREFIX)/bin/koyo"|' packaging/linux/koyo.desktop > "$(DESTDIR)$(PREFIX)/share/applications/koyo.desktop"
	@chmod 644 "$(DESTDIR)$(PREFIX)/share/applications/koyo.desktop"
	@install -m 644 koyo/assets/koyo.png "$(DESTDIR)$(PREFIX)/share/icons/hicolor/256x256/apps/koyo.png"
	@if command -v update-desktop-database >/dev/null 2>&1; then update-desktop-database "$(DESTDIR)$(PREFIX)/share/applications" >/dev/null 2>&1 || true; fi
	@if command -v gtk-update-icon-cache >/dev/null 2>&1; then gtk-update-icon-cache -f -t "$(DESTDIR)$(PREFIX)/share/icons/hicolor" >/dev/null 2>&1 || true; fi
	@echo Installed Koyo to $(PREFIX)/bin/koyo

install-windows: build-release
	@if not exist "%LOCALAPPDATA%\Programs\Koyo" mkdir "%LOCALAPPDATA%\Programs\Koyo"
	@copy /Y target\release\koyo.exe "%LOCALAPPDATA%\Programs\Koyo\koyo.exe" >NUL
	@echo Installed Koyo to %LOCALAPPDATA%\Programs\Koyo\koyo.exe

install-unsupported:
	@echo Automatic install is supported on Linux and Windows. Use make build-release or scripts/release-local.sh on macOS.
	@exit 1
