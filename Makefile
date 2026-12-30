E2E_DIR := tests/e2e
VM := behead-test
VM_TEST_DIR := /incant/tests/vm

# static aarch64 build for the rpi4. clang and rust-lld cross-compile it
# without an aarch64 gcc toolchain, and musl keeps it independent of the
# image's glibc.
RPI_TARGET := aarch64-unknown-linux-musl
RPI_BIN_DIR := target/$(RPI_TARGET)/release
RPI_SERVICE := behead
RPI_BINS := behead behead-demo behead-launcher
RPI_BIN := $(RPI_BIN_DIR)/behead
DEB_VERSION ?= $(shell sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml)
DEB_ARM64 := target/behead_$(DEB_VERSION)_arm64.deb
RELEASE_VERSION ?= $(DEB_VERSION)
RELEASE_TARGET ?= $(shell rustc -vV | sed -n 's/^host: //p')
RELEASE_DIST ?= dist
RELEASE_NAME = behead-v$(RELEASE_VERSION)-$(RELEASE_TARGET)
RPI_DIR := rpi
RPI_CERTS := $(RPI_DIR)/overlay/etc/behead/certs
RPI_CERT_DAYS := 3650
RPI_SELF_SIGNED := $(RPI_CERTS)/90-self-signed
RPI_CACHED := $(RPI_CERTS)/50-
# pairs earlier builds put there: PHONE_CERT's, and the cached ones from
# when they followed the self-signed one
RPI_CERTS_DROPPED := $(RPI_CERTS)/10-phone.* $(RPI_CERTS)/95-*
CERT_CACHE ?= $(HOME)/.cache/behead/certs
# desktop sessions. SESSION is the one shown on the headunit, in place of the
# demo; SESSIONS names more for `make image-rpi` to install beside it
SESSION ?=
SESSIONS ?=
SESSIONS_DIR := sessions
SESSION_NAMES := wayland kodi phosh waydroid launcher
KIOSK_SESSIONS := wayland kodi waydroid
selected_sessions = $(sort $(SESSION) $(SESSIONS))
unknown_sessions = $(filter-out $(SESSION_NAMES),$(selected_sessions))
check_sessions = $(if $(unknown_sessions),$(error unknown session $(unknown_sessions): one of $(SESSION_NAMES)))
session_depends = $(wildcard $(addprefix $(SESSIONS_DIR)/depends/,$(selected_sessions) \
	$(if $(filter $(KIOSK_SESSIONS),$(selected_sessions)),kiosk)))
RPI_SESSIONS_PATH := /usr/local/lib/behead/sessions
RPI_SESSIONS := $(RPI_DIR)/overlay$(RPI_SESSIONS_PATH)
RPI_SESSION_ENV := $(RPI_DIR)/overlay/etc/behead/session.env
RPI_DEPENDS := $(RPI_DIR)/depends
RPI_SESSION_DEPENDS = $(RPI_DEPENDS)/session-
RPI_APT_SOURCES := $(RPI_DIR)/overlay/etc/apt/sources.list.d
RPI_SESSION_SOURCES = $(RPI_APT_SOURCES)/session-
RPI_APT_PREFERENCES := $(RPI_DIR)/overlay/etc/apt/preferences.d
RPI_SESSION_PREFERENCES = $(RPI_APT_PREFERENCES)/session-
# kernel parameters the chosen sessions need, handed to raspi-provision
RPI_SESSION_CMDLINE := $(RPI_DIR)/session.cmdline
RPI_GEOCLUE := $(RPI_DIR)/overlay/etc/geoclue/conf.d/90-behead.conf
# applications the chosen sessions take from flathub, debian stable having
# none recent enough: a flatpak installation of the pi's kind, fetched here
# and carried in the image for the sessions to run from
session_flatpaks = $(shell cat /dev/null $(wildcard $(session_depends:%=%.flatpak)))
RPI_FLATPAK := $(RPI_DIR)/overlay/usr/share/behead/flatpak
RPI_FLATPAK_ARCH := aarch64
FETCH_FLATPAK ?= tools/fetch-flatpak.sh
# the parts of the map gnome maps shows with no network, when a session
# brings it: NAME=WEST,SOUTH,EAST,NORTH in degrees, with ; between. none
# unless asked for
MAPS_APPLICATION := org.gnome.Maps
MAP_AREAS ?=
RPI_MAPS := $(RPI_DIR)/overlay/usr/share/behead/maps
FETCH_MAPS ?= tools/fetch-maps.sh
# and the regions comaps shows, searches and routes on with no network, by
# the names it gives them (`tools/fetch-comaps.py --list`), with ; between.
# tennessee is two, and nashville near where they meet
COMAPS_APPLICATION := app.comaps.comaps
COMAPS_REGIONS ?= US_California_Santa_Clara_Palo Alto;US_Tennessee_West;US_Tennessee_East
RPI_COMAPS := $(RPI_DIR)/overlay/usr/share/behead/comaps
FETCH_COMAPS ?= tools/fetch-comaps.py
RPI_WAYDROID := $(RPI_DIR)/overlay/usr/share/waydroid-extra/images
RPI_WAYDROID_ARCH := arm64
WAYDROID_CACHE ?= $(HOME)/.cache/behead/waydroid
FETCH_WAYDROID ?= tools/fetch-waydroid.py
# apps android comes with on the pi, put into its system image: f-droid and osmand~
RPI_ANDROID_ABI := arm64-v8a
WAYDROID_APPS := org.fdroid.fdroid net.osmand.plus
APK_CACHE ?= $(HOME)/.cache/behead/apk/fdroid
FETCH_FDROID ?= tools/fetch-fdroid.py
PREINSTALL_APKS ?= tools/preinstall-apks.py
# what is on the usb cable for test-device: rpi, a flashed pi showing the
# demo, or esp32, a board whose firmware shows the launcher
DEVICE ?= rpi
DEVICE_NAMES := rpi esp32
DEVICE_TEST_DIR := tests/device
DEVICE_TESTS = $(if $(filter esp32,$(DEVICE)),test_firmware,test_device)
check_device = $(if $(filter $(DEVICE_NAMES),$(DEVICE)),,$(error unknown device $(DEVICE): one of $(DEVICE_NAMES)))
PYUSB := pyusb==1.3.1
RASPI_PROVISION ?= cargo run --quiet --release --manifest-path $(abspath ../raspi-provision/Cargo.toml) --
# where a pi answers on its usb cable once behead has let go of the port:
# raspi-provision's shared-rndis connection. ota-rpi flashes through it
# unless OTA_ADDRESS names another way to the pi
RPI_USB_ADDRESS := 10.55.0.1
OTA_ADDRESS ?= $(RPI_USB_ADDRESS)

ESP32_DIR := esp32
ESP32_PHONE := $(ESP32_DIR)/certs/phone
# the pair ../dexter takes out of the android auto app
ESP32_CACHED := $(CERT_CACHE)/carservice
# the usb port the firmware is the phone on: high, the chip's high speed
# port, or full, its full speed controller on the pins of its debug port
ESP32_PORT ?= high
# the chip's revision: v1 for those before v3, or v3. a build runs on one or
# the other, and v3 takes a later esp-idf, the first to know it, with a
# compiler of its own: so each is built in a directory of its own
ESP32_CHIP ?= v1
ESP32_V3_IDF := v5.4.4
# by their whole paths: the build looks for them from its own directory,
# which is not the firmware's once CARGO_TARGET_DIR names it
ESP32_SETTINGS := defaults $(if $(filter full,$(ESP32_PORT)),full-speed) $(if $(filter v3,$(ESP32_CHIP)),rev3)
ESP32_SDKCONFIG := $(subst $(eval) ,;,$(foreach name,$(ESP32_SETTINGS),$(abspath $(ESP32_DIR)/sdkconfig.$(name))))
# from esp32, where the firmware's tools are
ESP32_TARGET := target$(if $(filter v3,$(ESP32_CHIP)),/v3)
ESP32_CARGO = cd $(ESP32_DIR) && $(if $(filter v3,$(ESP32_CHIP)),ESP_IDF_VERSION=$(ESP32_V3_IDF)) \
	CARGO_TARGET_DIR=$(ESP32_TARGET) ESP_IDF_SDKCONFIG_DEFAULTS="$(ESP32_SDKCONFIG)" cargo
ESP32_ELF := $(ESP32_TARGET)/riscv32imafc-esp-espidf/release/behead-esp32
ESP32_MAPS ?=
ESP32_BUILT_IN_MAPS := $(ESP32_DIR)/maps

FLIPPER_DIR := flipper
FLIPPER_CORE := $(FLIPPER_DIR)/core
FLIPPER_TARGET := thumbv7em-none-eabihf
FLIPPER_ASSETS := $(FLIPPER_DIR)/assets
FLIPPER_OBJ := $(FLIPPER_DIR)/behead_flipper.o
FLIPPER_ICON := $(FLIPPER_DIR)/behead_10px.png
FLIPPER_CERT := $(FLIPPER_ASSETS)/phone
FLIPPER_CACHED := $(CERT_CACHE)/carservice
# target flipper firmware sdk: unleashed, momentum, or official
FLIPPER_FW ?= unleashed
FLIPPER_CHANNEL ?= release
FLIPPER_INDEX ?= $(if $(filter unleashed,$(FLIPPER_FW)),https://up.unleashedflip.com/directory.json,$(if $(filter momentum,$(FLIPPER_FW)),https://up.momentum-fw.dev/firmware/directory.json,https://update.flipperzero.one/firmware/directory.json))
UFBT ?= uv run --no-project --with ufbt ufbt

# `make clean-build`: cargo's own target (cargo clean), dist/, the firmware's,
# both chips', flipper build outputs, and what image-rpi and build-esp32 copy out of them
CLEAN_BUILD := $(RELEASE_DIST) $(ESP32_DIR)/target $(ESP32_BUILT_IN_MAPS) $(RPI_BINS:%=$(RPI_DIR)/overlay/usr/local/bin/%) \
	$(FLIPPER_CORE)/target $(FLIPPER_DIR)/dist $(FLIPPER_ASSETS) $(FLIPPER_OBJ) $(FLIPPER_ICON)
# `make clean-intermediates`: these cargo targets less the files at the top of
# each release/ dir, the pi binaries and firmware that image-rpi and flash-esp32
# read. the next build compiles every crate again
CLEAN_INTERMEDIATES := target $(ESP32_DIR)/target $(FLIPPER_CORE)/target
# `make clean-deps`: esp-idf and its compilers, about 5 GB the next firmware
# build fetches again, and the debs raspi-provision's bake fetched with apt
CLEAN_DEPS := $(ESP32_DIR)/.embuild $(RPI_DIR)/images/.apt-cache
# `make clean-data`: what sessions-rpi copies or reflinks out of the caches
# in ~/.cache/behead, and makes again from them without a network: the
# flatpak installation, the maps and comaps regions, the android images, and
# the cached certificate pairs it syncs each build
CLEAN_DATA := $(RPI_FLATPAK) $(RPI_MAPS) $(RPI_COMAPS) $(RPI_WAYDROID) $(RPI_CACHED)* $(RPI_CERTS_DROPPED)
# no tier takes the generated self-signed pairs or esp32/certs: they are in
# images on the pi and on boards, and a car that accepted one is shown another after a rebuild. nor rpi/images/*.img.gz,
# which are flashable

.PHONY: build build-rpi deb-arm64 build-esp32 build-flipper build-flipper-sim certs-flipper flash-flipper push-certs-flipper reboot-flipper lint test test-e2e test-e2e-rpi vm test-vm demo-vm dhu test-dhu demo-dhu certs-rpi sessions-rpi image-rpi \
	flash-rpi release-rpi ota-rpi deploy-rpi certs-esp32 flash-esp32 monitor-esp32 test-device headunit headunit-dhu precommit bump release media \
	clean clean-build clean-intermediates clean-deps clean-data

build:
	cargo build --release --locked

# the one phone certificate the esp32-p4 firmware is built with: PHONE_CERT
# and PHONE_KEY, else the pair in CERT_CACHE, else a self-signed one, which
# openauto accepts and a stricter car may not
certs-esp32:
	mkdir -p $(dir $(ESP32_PHONE))
	cert="$(or $(PHONE_CERT),$(wildcard $(ESP32_CACHED).crt))"; key="$(or $(PHONE_KEY),$(wildcard $(ESP32_CACHED).key))"; \
	if [ -n "$$key" ]; then install -m 644 "$$cert" $(ESP32_PHONE).crt; install -m 600 "$$key" $(ESP32_PHONE).key; \
	elif [ ! -f $(ESP32_PHONE).key ]; then openssl req -x509 -newkey rsa:2048 -nodes -days $(RPI_CERT_DAYS) \
		-subj /O=behead-dev -keyout $(ESP32_PHONE).key -out $(ESP32_PHONE).crt; fi
	openssl x509 -in $(ESP32_PHONE).crt -noout -subject -issuer -enddate

# the firmware has its own toolchain and target (see esp32/README.md). the
# first build fetches esp-idf, several gigabytes, into esp32/.embuild.
# ESP32_MAPS are maps from tools/fetch-map.py to build in, for a board with
# no card or none with maps on it; without them the firmware has none
build-esp32: certs-esp32
	rm -rf $(ESP32_BUILT_IN_MAPS)
	mkdir -p $(ESP32_BUILT_IN_MAPS)
	$(if $(ESP32_MAPS),cp $(ESP32_MAPS) $(ESP32_BUILT_IN_MAPS))
	$(ESP32_CARGO) build --release

# write the firmware to a board on usb
flash-esp32: build-esp32
	$(ESP32_CARGO) run --release

# show what the board logs, with addresses as the names in the firmware
# built last. ctrl-c stops it
monitor-esp32:
	cd $(ESP32_DIR) && espflash monitor --elf $(ESP32_ELF)

# phone certificate bundled into the flipper .fap: PHONE_CERT/PHONE_KEY if set,
# else the cached Google pair when not expired, else a valid 10-year self-signed
# RSA-2048 pair (accepted by OpenAuto, Sprinter, Micra, and make headunit)
certs-flipper:
	mkdir -p $(FLIPPER_ASSETS)
	@if [ -n "$(PHONE_CERT)" ] && [ -n "$(PHONE_KEY)" ]; then \
		install -m 644 "$(PHONE_CERT)" $(FLIPPER_CERT).crt; install -m 600 "$(PHONE_KEY)" $(FLIPPER_CERT).key; \
	elif [ -f "$(FLIPPER_CACHED).crt" ] && [ -f "$(FLIPPER_CACHED).key" ] && \
		openssl x509 -in "$(FLIPPER_CACHED).crt" -noout -checkend 0 >/dev/null 2>&1; then \
		install -m 644 "$(FLIPPER_CACHED).crt" $(FLIPPER_CERT).crt; install -m 600 "$(FLIPPER_CACHED).key" $(FLIPPER_CERT).key; \
	else \
		if [ -f "$(FLIPPER_CACHED).crt" ]; then echo "warning: $(FLIPPER_CACHED).crt has expired; bundling valid self-signed RSA-2048 fallback" >&2; fi; \
		if [ ! -f $(FLIPPER_CERT).key ] || ! openssl x509 -in $(FLIPPER_CERT).crt -noout -checkend 0 >/dev/null 2>&1; then \
			openssl req -x509 -newkey rsa:2048 -nodes -days $(RPI_CERT_DAYS) \
				-subj /O=behead-flipper -keyout $(FLIPPER_CERT).key -out $(FLIPPER_CERT).crt; \
		fi; \
	fi
	openssl x509 -in $(FLIPPER_CERT).crt -noout -subject -issuer -enddate

# host tcp simulator for flipper/core used by e2e tests
build-flipper-sim:
	cargo build --release --locked --manifest-path $(FLIPPER_CORE)/Cargo.toml --features host-sim --bin flipper-sim

# build flipper/dist/behead.fap using the no_std aap core + ufbt
FLIPPER_TOOLCHAIN_BIN := $(HOME)/.ufbt/toolchain/current/bin
build-flipper: certs-flipper
	python3 tools/make-flipper-splash.py --out-dir $(FLIPPER_ASSETS) --icon $(FLIPPER_ICON)
	rustup target add $(FLIPPER_TARGET)
	RUSTFLAGS="-C target-cpu=cortex-m4 -C force-unwind-tables=no --remap-path-prefix $(CURDIR)=/b --remap-path-prefix $(HOME)=/h" \
		cargo build --release --locked --manifest-path $(FLIPPER_CORE)/Cargo.toml --target $(FLIPPER_TARGET) --lib
	python3 tools/link-flipper-core.py --toolchain-bin $(FLIPPER_TOOLCHAIN_BIN) \
		--archive $(FLIPPER_CORE)/target/$(FLIPPER_TARGET)/release/libbehead_flipper.a --out $(FLIPPER_OBJ)
	cd $(FLIPPER_DIR) && $(UFBT) update --index-url=$(FLIPPER_INDEX) --channel=$(FLIPPER_CHANNEL) && $(UFBT)

# deploy and launch behead.fap on a usb-connected flipper zero
flash-flipper: build-flipper
	-uv run --no-project --with $(PYUSB) python tools/release-usb.py --wait 8
	@for i in 1 2 3 4 5 6 7 8 9 10; do lsusb -d 0483:5740 >/dev/null 2>&1 && break; sleep 1; done; sleep 1
	cd $(FLIPPER_DIR) && $(UFBT) launch

# copy valid cached certificate pairs from CERT_CACHE plus a valid self-signed RSA-2048 fallback onto Flipper SD
FLIPPER_STORAGE := uv run --no-project --with colorlog --with pyserial python $(HOME)/.ufbt/current/scripts/storage.py
push-certs-flipper: certs-flipper
	-uv run --no-project --with $(PYUSB) python tools/release-usb.py --wait 8
	@for i in 1 2 3 4 5 6 7 8 9 10; do lsusb -d 0483:5740 >/dev/null 2>&1 && break; sleep 1; done; sleep 1
	$(FLIPPER_STORAGE) -p auto mkdir /ext/apps_data/behead || true
	$(FLIPPER_STORAGE) -p auto mkdir /ext/apps_data/behead/certs || true
	@for key in $(CERT_CACHE)/*.key; do cert=$${key%.key}.crt; test -f "$$key" && test -f "$$cert" || continue; \
		name=$$(basename "$$key" .key); \
		if openssl x509 -in "$$cert" -noout -checkend 0 >/dev/null 2>&1; then \
			$(FLIPPER_STORAGE) -p auto send "$$cert" "/ext/apps_data/behead/certs/50-$$name.crt"; \
			$(FLIPPER_STORAGE) -p auto send "$$key" "/ext/apps_data/behead/certs/50-$$name.key"; \
		else \
			echo "warning: skipping expired $$cert (removing stale copy from Flipper SD if present)" >&2; \
			$(FLIPPER_STORAGE) -p auto remove "/ext/apps_data/behead/certs/$$name.crt" || true; \
			$(FLIPPER_STORAGE) -p auto remove "/ext/apps_data/behead/certs/$$name.key" || true; \
			$(FLIPPER_STORAGE) -p auto remove "/ext/apps_data/behead/certs/50-$$name.crt" || true; \
			$(FLIPPER_STORAGE) -p auto remove "/ext/apps_data/behead/certs/50-$$name.key" || true; \
		fi; \
	done
	@if [ -f "$(RPI_SELF_SIGNED).crt" ] && [ -f "$(RPI_SELF_SIGNED).key" ] && \
		openssl x509 -in "$(RPI_SELF_SIGNED).crt" -noout -checkend 0 >/dev/null 2>&1; then \
		$(FLIPPER_STORAGE) -p auto send "$(RPI_SELF_SIGNED).crt" "/ext/apps_data/behead/certs/90-self-signed.crt"; \
		$(FLIPPER_STORAGE) -p auto send "$(RPI_SELF_SIGNED).key" "/ext/apps_data/behead/certs/90-self-signed.key"; \
	else \
		$(FLIPPER_STORAGE) -p auto send "$(FLIPPER_CERT).crt" "/ext/apps_data/behead/certs/90-self-signed.crt"; \
		$(FLIPPER_STORAGE) -p auto send "$(FLIPPER_CERT).key" "/ext/apps_data/behead/certs/90-self-signed.key"; \
	fi

# hands-free reboot of a usb-connected flipper zero (works from behead AOA via USB-ISR or from CDC)
reboot-flipper:
	@if lsusb -d 12d1:107e >/dev/null 2>&1 || lsusb -d 18d1:2d00 >/dev/null 2>&1; then \
		uv run --no-project --with $(PYUSB) python tools/release-usb.py --reboot --wait 8; \
	elif [ -e /dev/ttyACM0 ]; then \
		printf 'power reboot\r\n' > /dev/ttyACM0; \
	fi
	@for i in 1 2 3 4 5 6 7 8 9 10; do lsusb -d 0483:5740 >/dev/null 2>&1 && break; sleep 1; done

build-rpi:
	rustup target add $(RPI_TARGET)
	CC_aarch64_unknown_linux_musl=clang CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
		cargo build --release --locked --target $(RPI_TARGET) $(RPI_BINS:%=-p %)

# rootless deterministic arm64 debian package with the static musl binaries,
# session scripts, and default systemd/functionfs helpers
deb-arm64: build-rpi
	tools/build-deb.sh --bin-dir $(RPI_BIN_DIR) --out $(DEB_ARM64) --version $(DEB_VERSION) --arch arm64

test:
	cargo test --locked
	cargo test --locked --manifest-path $(FLIPPER_CORE)/Cargo.toml

# HEADED=1 (or a port) shows what the scripted headunit receives, live in a
# browser, at a url the tests print. TESTS picks modules, classes or tests to
# run. OPEN opens the viewer, or the demo's screen, once it is up; OPEN= to not.
HEADED ?=
TESTS ?=
OPEN ?= 1
DEFAULT_VIEWER_PORT := 8090
VIEWER_PORT = $(if $(filter 1,$(HEADED)),$(DEFAULT_VIEWER_PORT),$(HEADED))
LOCAL_VIEWER = http://127.0.0.1:$(VIEWER_PORT)/
VM_ADDRESS = $(shell incus list $(VM) -c 4 -f csv | sed 's/ .*//')
OPEN_WAIT := 300
# in the background: wait until a url answers, then run a command on it
open_when_up = $(if $(OPEN),(timeout $(OPEN_WAIT) sh -c 'until curl -s -o /dev/null "$$0"; do sleep 1; done' \
	"$(1)" && $(2)) > /dev/null 2>&1 &)

test-e2e: build build-flipper-sim
	$(if $(HEADED),$(call open_when_up,$(LOCAL_VIEWER),xdg-open $(LOCAL_VIEWER)))
	cd $(E2E_DIR) && BEHEAD_HEADED=$(HEADED) python3 -m unittest -v $(TESTS)

# the same tests against the rpi binary, run through qemu user emulation
test-e2e-rpi: build-rpi
	cd $(E2E_DIR) && BEHEAD_HEADED=$(HEADED) BEHEAD_BIN=$(abspath $(RPI_BIN)) python3 -m unittest -v $(TESTS)

# incus reads instance config from stdin when it is not a terminal
vm:
	incant up < /dev/null

# usb gadget tests, run as root inside the vm against the host-built binary.
# includes the rpi service rehearsal: unit file, live encoder, g_ether handover
test-vm: build
	$(if $(HEADED),$(call open_when_up,http://$(VM_ADDRESS):$(VIEWER_PORT)/,xdg-open http://$(VM_ADDRESS):$(VIEWER_PORT)/))
	incus exec $(VM) --cwd $(VM_TEST_DIR) --env BEHEAD_HEADED=$(HEADED) -- python3 -m unittest -v $(TESTS) < /dev/null

# openauto as the headunit, on a screen you can drive with a vnc viewer or a
# browser. SESSION=wayland, kodi, phosh, waydroid or launcher shows a session
# instead of the demo. opens gvncviewer when installed, otherwise the browser
DEMO_VNC = $(VM_ADDRESS):0
DEMO_WEB = http://$(VM_ADDRESS):6080/vnc.html?autoconnect=1&resize=scale
demo-vm: build
	$(check_sessions)
	$(call open_when_up,$(DEMO_WEB),$(if $(shell command -v gvncviewer),gvncviewer $(DEMO_VNC),xdg-open "$(DEMO_WEB)"))
	incus exec $(VM) -t --env VIDEO_CMD="$(VIDEO_CMD)" --env SESSION="$(SESSION)" -- bash $(VM_TEST_DIR)/demo.sh

# Google's DHU from the Android SDK: a second independent headunit beside
# openauto, run on this machine over TCP. it needs a Google signed
# certificate, as a strict car does (docs/certificates.md)
DHU_DIR ?= $(ANDROID_HOME)/extras/google/auto
DHU_LIBS ?= $(HOME)/.cache/behead/dhu/lib
DHU_DIR_TESTS := tests/dhu
dhu_env = BEHEAD_DHU_DIR=$(DHU_DIR) BEHEAD_DHU_LIBS=$(DHU_LIBS) CERT_CACHE=$(CERT_CACHE)
dhu:
	tools/fetch-dhu.sh $(DHU_DIR) $(DHU_LIBS)

test-dhu: build build-flipper-sim
	cd $(DHU_DIR_TESTS) && $(dhu_env) python3 -m unittest -v $(TESTS)

# the demo with the DHU's window as the car's screen. its console takes
# commands such as `night`, `dpad rotate left` or `help`
demo-dhu: build
	$(dhu_env) VIDEO_CMD="$(VIDEO_CMD)" $(DHU_DIR_TESTS)/demo.sh

$(RPI_DIR)/customize.env:
	cp $(RPI_DIR)/customize.env.example $@

# the certificates the RPi4 offers the car, as NAME.crt and NAME.key pairs
# in rpi/overlay/etc/behead/certs, tried in name order until the car
# accepts one: every pair ../dexter left in CERT_CACHE, kept in step with
# the cache on each build, then a self-signed pair, which openauto accepts
# but a stricter car does not (R8). Google's pairs go ahead of it because
# the RPi4 forgets the accepted certificate at every boot, and a strict car would
# refuse the first connection after each. a certificate in the cache
# without a key, as the root is, has nothing to present. drop in any others
# by hand.
certs-rpi:
	mkdir -p $(RPI_CERTS)
	test -f $(RPI_SELF_SIGNED).key || openssl req -x509 -newkey rsa:2048 -nodes -days $(RPI_CERT_DAYS) \
		-subj /O=behead-dev -keyout $(RPI_SELF_SIGNED).key -out $(RPI_SELF_SIGNED).crt
	rm -f $(RPI_CACHED)* $(RPI_CERTS_DROPPED)
	for key in $(CERT_CACHE)/*.key; do cert=$${key%.key}.crt; test -f $$key && test -f $$cert || continue; \
		name=$$(basename $$key .key); \
		install -m 644 $$cert $(RPI_CACHED)$$name.crt; install -m 600 $$key $(RPI_CACHED)$$name.key; \
	done
	for cert in $(RPI_CERTS)/*.crt; do key=$${cert%.crt}.key; \
		test "$$(openssl x509 -in $$cert -noout -pubkey)" = "$$(openssl pkey -in $$key -pubout)" \
			|| { echo "$$key does not belong to $$cert" >&2; exit 1; }; \
		echo "$$cert:"; openssl x509 -in $$cert -noout -subject -issuer -enddate; \
		openssl x509 -in $$cert -noout -checkend 0 || echo "warning: $$cert has expired" >&2; \
	done

# the desktop sessions in the pi image. every session script goes in, being
# small, but only the SESSION and SESSIONS chosen get their packages, with
# the apt source for them where debian stable has none and the kernel
# parameters they need, and waydroid the android images it starts from,
# with its apps put into the system image. SESSION becomes the video
# command, in a session.env the service reads after behead.env; without one
# the image shows the demo. whatever an earlier build chose is removed.
sessions-rpi:
	$(check_sessions)
	rm -rf $(RPI_SESSIONS) $(RPI_SESSION_ENV) $(RPI_SESSION_DEPENDS)* $(RPI_SESSION_SOURCES)* \
		$(RPI_SESSION_PREFERENCES)* $(RPI_WAYDROID) $(RPI_FLATPAK) $(RPI_MAPS) $(RPI_COMAPS)
	install -D -t $(RPI_SESSIONS) $(SESSIONS_DIR)/*.sh $(SESSIONS_DIR)/*.py
	install -D -m 644 $(SESSIONS_DIR)/geoclue.conf $(RPI_GEOCLUE)
	$(foreach list,$(session_depends),install -D -m 644 $(list) $(RPI_SESSION_DEPENDS)$(notdir $(list));)
	$(foreach list,$(wildcard $(session_depends:%=%.sources)),install -D -m 644 $(list) $(RPI_SESSION_SOURCES)$(notdir $(list));)
	$(foreach pins,$(wildcard $(session_depends:%=%.preferences)),install -D -m 644 $(pins) $(RPI_SESSION_PREFERENCES)$(basename $(notdir $(pins)));)
	cat /dev/null $(wildcard $(session_depends:%=%.cmdline)) > $(RPI_SESSION_CMDLINE)
	$(if $(session_flatpaks),$(FETCH_FLATPAK) $(RPI_FLATPAK_ARCH) $(RPI_FLATPAK) $(session_flatpaks))
	$(if $(filter $(MAPS_APPLICATION),$(session_flatpaks)),areas='$(MAP_AREAS)'; IFS=';'; set -f; set -- $$areas; unset IFS; \
		[ $$# -eq 0 ] || $(FETCH_MAPS) $(RPI_MAPS) "$$@")
	$(if $(filter $(COMAPS_APPLICATION),$(session_flatpaks)),regions='$(COMAPS_REGIONS)'; IFS=';'; set -f; set -- $$regions; unset IFS; \
		[ $$# -eq 0 ] || $(FETCH_COMAPS) --flatpak $(RPI_FLATPAK) --out $(RPI_COMAPS) "$$@")
ifneq ($(SESSION),)
	echo 'VIDEO_CMD="$(RPI_SESSIONS_PATH)/$(SESSION).sh {width} {height} {fps}"' > $(RPI_SESSION_ENV)
	cat /dev/null $(wildcard $(SESSIONS_DIR)/depends/$(SESSION).env) >> $(RPI_SESSION_ENV)
endif
ifneq ($(filter waydroid,$(SESSION) $(SESSIONS)),)
	$(FETCH_WAYDROID) --arch $(RPI_WAYDROID_ARCH) --out $(WAYDROID_CACHE)/$(RPI_WAYDROID_ARCH)
	mkdir -p $(RPI_WAYDROID)
	cp --reflink=auto $(WAYDROID_CACHE)/$(RPI_WAYDROID_ARCH)/*.img $(RPI_WAYDROID)
	set -e; apks=; for app in $(WAYDROID_APPS); do \
		apks="$$apks $$($(FETCH_FDROID) $$app --abi $(RPI_ANDROID_ABI) --out $(APK_CACHE) | sed -n 's/.*: verified //p')"; \
	done; $(PREINSTALL_APKS) $(RPI_WAYDROID)/system.img --abi $(RPI_ANDROID_ABI) $$apks
endif

# flashable sdcard image, built by raspi-provision and gzip-compressed, at
# rpi/images/<hostname>-<session>.img.gz, -demo without a SESSION. each
# session has its own, so building one leaves the others to flash later
RPI_HOSTNAME = $(shell sed -n 's/^CUSTOM_HOSTNAME=//p' $(RPI_DIR)/customize.env)
RPI_IMAGE = images/$(RPI_HOSTNAME)-$(or $(SESSION),demo).img.gz
image-rpi: build-rpi $(RPI_DIR)/customize.env certs-rpi sessions-rpi
	install -D -t $(RPI_DIR)/overlay/usr/local/bin $(RPI_BINS:%=$(RPI_BIN_DIR)/%)
	cd $(RPI_DIR) && CMDLINE_EXTRA="$$(cat $(abspath $(RPI_SESSION_CMDLINE)))" $(RASPI_PROVISION) image $(RPI_IMAGE)

# DESTRUCTIVE: write the image of SESSION, or the demo's, to the sdcard that
# MOUNT_DEVICE names in rpi/customize.env. a card flashed before keeps its
# home, media and settings (raspi-provision's persist partition) unless WIPE
# is set, here and in ota-rpi
WIPE ?=
flash-rpi:
	cd $(RPI_DIR) && $(RASPI_PROVISION) flash $(if $(WIPE),--wipe) $(RPI_IMAGE)

# ask the behead on the usb cable to give the port back to usb networking,
# so the pi answers ssh at RPI_USB_ADDRESS. it stays so until the service is
# started again, or the pi is
release-rpi:
	uv run --no-project --with $(PYUSB) python tools/release-usb.py

# DESTRUCTIVE: write the same image to the card inside a running pi, over
# ssh, and restart it. the card stays in. over the usb cable, with the port
# asked for first, unless OTA_ADDRESS names the pi on another network
ota-rpi: $(if $(filter $(RPI_USB_ADDRESS),$(OTA_ADDRESS)),release-rpi)
	cd $(RPI_DIR) && ADDRESS=$(OTA_ADDRESS) $(RASPI_PROVISION) ota $(if $(WIPE),--wipe) $(RPI_IMAGE)

# copy freshly built binaries to a running pi and restart the service. they
# land in the ram layer, so this leaves the card itself untouched: a reboot
# returns to the binaries in the image. same login as raspi-provision.
RPI_ADDRESS ?= $(shell sed -n 's/^ADDRESS=//p' $(RPI_DIR)/customize.env 2>/dev/null)
deploy-rpi: build-rpi
	scp $(RPI_BINS:%=$(RPI_BIN_DIR)/%) root@$(RPI_ADDRESS):/tmp/
	ssh root@$(RPI_ADDRESS) 'systemctl stop $(RPI_SERVICE) && cd /tmp && install -m 755 $(RPI_BINS) /usr/local/bin/ \
		&& systemctl start $(RPI_SERVICE) && systemctl is-active $(RPI_SERVICE)'

# laptop as headunit, against the DEVICE connected by usb cable or over TCP
# (DEVICE_TCP=host:port). SOAK is seconds for the esp32's music to play on,
# to show a stall that takes minutes to come: without it that test is left out
SOAK ?=
DEVICE_TCP ?=
test-device:
	$(check_device)
	$(if $(HEADED),$(call open_when_up,$(LOCAL_VIEWER),xdg-open $(LOCAL_VIEWER)))
	cd $(DEVICE_TEST_DIR) && BEHEAD_HEADED=$(HEADED) BEHEAD_SOAK=$(SOAK) BEHEAD_DEVICE_TCP=$(DEVICE_TCP) \
		$(if $(DEVICE_TCP),python3,uv run --no-project --with $(PYUSB) python) -m unittest -v \
		$(or $(TESTS),$(DEVICE_TESTS))

# the browser as the headunit of whatever device is on the cable (or DEVICE_TCP=host:port):
# its video on a page, the mouse on the picture as a finger. ctrl-c stops it
headunit: HEADED = 1
headunit:
	$(call open_when_up,$(LOCAL_VIEWER),xdg-open $(LOCAL_VIEWER))
	cd $(DEVICE_TEST_DIR) && BEHEAD_DEVICE_TCP=$(DEVICE_TCP) \
		$(if $(DEVICE_TCP),python3,uv run --no-project --with $(PYUSB) python) headunit.py

# Google's real DHU window against whatever device is on the usb cable (Flipper Zero,
# RPi4, ESP32-P4) or at DEVICE_TCP=host:port. console accepts `night`, `speed`, `fuel`, `quit`
headunit-dhu:
	cd $(DEVICE_TEST_DIR) && $(dhu_env) BEHEAD_DEVICE_TCP=$(DEVICE_TCP) \
		$(if $(DEVICE_TCP),python3,uv run --no-project --with $(PYUSB) python) headunit_dhu.py

lint:
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings
	cargo fmt --check --manifest-path $(FLIPPER_CORE)/Cargo.toml
	cargo clippy --locked --manifest-path $(FLIPPER_CORE)/Cargo.toml --all-targets --all-features -- -D warnings

precommit: lint test test-e2e

# forge-portable local release tarball and checksums in dist/ (reap-compatible)
release: build
	rm -rf $(RELEASE_DIST)/$(RELEASE_NAME)
	mkdir -p $(RELEASE_DIST)/$(RELEASE_NAME)
	install -m 755 target/release/behead $(RELEASE_DIST)/$(RELEASE_NAME)/behead
	for f in LICENSE README.md; do [ ! -f $$f ] || cp $$f $(RELEASE_DIST)/$(RELEASE_NAME)/; done
	tar -C $(RELEASE_DIST) -czf $(RELEASE_DIST)/$(RELEASE_NAME).tar.gz $(RELEASE_NAME)
	rm -rf $(RELEASE_DIST)/$(RELEASE_NAME)
	cd $(RELEASE_DIST) && LC_ALL=C sha256sum behead-* > SHA256SUMS

# deterministic 1280x800 OLED dark hero capture into docs/media/hero.png
media: build
	python3 tools/capture-media.py

# file-only version bump (no git mutations). defaults to LEVEL=minor (patch -> 0);
# override with LEVEL=patch|minor|major or VERSION=X.Y.Z
LEVEL ?= minor
VERSION ?=
bump:
	python3 tools/bump.py --level $(LEVEL) $(if $(VERSION),--version $(VERSION))

clean-build:
	cargo clean
	rm -rf $(CLEAN_BUILD)

clean-intermediates:
	for t in $(CLEAN_INTERMEDIATES); do [ ! -d $$t ] || { \
		find $$t -regextype posix-extended ! -type d ! -name CACHEDIR.TAG \
			\( -name '*.d' -o -name '.*' -o ! -regex "$$t/([^/]+/)?release/[^/]+" \) -delete && \
		find $$t -mindepth 1 -type d -empty -delete; } || exit 1; done
	find tests tools -type d -name __pycache__ -writable -exec rm -rf {} +

clean-deps:
	rm -rf $(CLEAN_DEPS)

clean: clean-build clean-deps

clean-data:
	rm -rf $(CLEAN_DATA)
