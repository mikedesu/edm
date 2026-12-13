# edm by way of make, for those who would rather not type the cargo commands. Each of
# these is a line or two of cargo. `make help` prints the lines below that begin with ##.

## make             build the program: target/release/edm
## make install     build it, and have cargo put it where cargo keeps programs:
##                  ~/.cargo/bin, unless cargo was told otherwise
## make uninstall   take it away from there again
## make test        run the tests
## make check       what a change has to pass: rustfmt, clippy and the tests
## make clean       remove everything that was built
## make help        print this
##
## To install it for everyone on the machine, build it as yourself and copy it as root:
##
##     make
##     sudo make install PREFIX=/usr/local
##
## With a PREFIX, `make install` copies the program that `make` built to PREFIX/bin and
## builds nothing itself, so that nothing is ever built as root. `make uninstall` with
## the same PREFIX removes it from there. DESTDIR goes in front of the PREFIX, for
## those who make packages, and with a DESTDIR alone the PREFIX is /usr/local.
##
## What edm needs to be built, tools/install-deps.sh installs.

CARGO ?= cargo

# notcurses as tools/install-deps.sh builds it into this folder. pkg-config is told to look
# there first. Its headers are then not in a folder of the system, where a clang of 16 or
# newer stops at what notcurses.h does with strdup: the bindings are made under
# _XOPEN_SOURCE alone, which leaves strdup undeclared. clang 14 only warns of it, and so
# does a newer one with the flag below.
NOTCURSES_PC := $(patsubst %/,%,$(dir $(abspath $(firstword $(MAKEFILE_LIST)))))/deps/notcurses/lib/pkgconfig
ifneq ($(wildcard $(NOTCURSES_PC)/notcurses.pc),)
export PKG_CONFIG_PATH := $(NOTCURSES_PC)$(if $(PKG_CONFIG_PATH),:$(PKG_CONFIG_PATH))
export BINDGEN_EXTRA_CLANG_ARGS := $(strip $(BINDGEN_EXTRA_CLANG_ARGS) -Wno-error=implicit-function-declaration)
endif

# Where cargo builds: `target` in this folder, unless the environment names another.
BIN := $(or $(CARGO_TARGET_DIR),target)/release/edm

# A DESTDIR alone means the usual place under it.
ifdef DESTDIR
PREFIX ?= /usr/local
endif

# zsh hands on a PREFIX of ~/.local as it was typed, and the shell that runs these recipes
# does not take a ~ inside quotes for the home folder.
ifdef PREFIX
override PREFIX := $(patsubst ~/%,$(HOME)/%,$(PREFIX))
endif

.DEFAULT_GOAL := build
.PHONY: build install uninstall test check clean help

build:
	$(CARGO) build --release --locked

# Without a PREFIX it is cargo that installs, for whoever runs it. Under sudo that is root,
# who seldom has cargo, and whose own folder is nowhere anybody else finds a program.
#
# `cargo install` asks the index of crates.io every time, lock file or not, and fails where
# there is no network. Once the program is built there is nothing left to ask it for, so
# the build comes first, and the install is told to stay off the network.
install:
ifdef PREFIX
	@test -f "$(BIN)" || { \
	    echo "$(BIN) is not there. This copies it, and builds nothing." >&2; \
	    echo "Run make first, as yourself." >&2; \
	    exit 1; }
	install -d "$(DESTDIR)$(PREFIX)/bin"
	install -m 755 "$(BIN)" "$(DESTDIR)$(PREFIX)/bin/edm"
else
	@if [ "$$(id -u)" = 0 ] && [ -n "$$SUDO_USER" ]; then \
	    echo "Under sudo, say where it is to go, and build it as yourself first:" >&2; \
	    echo "    make" >&2; \
	    echo "    sudo make install PREFIX=/usr/local" >&2; \
	    exit 1; fi
	$(CARGO) build --release --locked
	$(CARGO) install --path . --locked --offline
endif

uninstall:
ifdef PREFIX
	rm -f "$(DESTDIR)$(PREFIX)/bin/edm"
else
	@if [ "$$(id -u)" = 0 ] && [ -n "$$SUDO_USER" ]; then \
	    echo "Under sudo, say where it was put:" >&2; \
	    echo "    sudo make uninstall PREFIX=/usr/local" >&2; \
	    exit 1; fi
	$(CARGO) uninstall edm
endif

test:
	$(CARGO) test --locked

check:
	$(CARGO) fmt --check
	$(CARGO) clippy --all-targets --locked -- -D warnings
	$(CARGO) test --locked

clean:
	$(CARGO) clean

help:
	@sed -n 's/^## \{0,1\}//p' $(firstword $(MAKEFILE_LIST))
