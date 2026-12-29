# probe-wink: one entry point per part. Each target regenerates its outputs from source.
#
#   make pcb         schematic -> ERC/netlist check -> board (place, route, DRC, layout checks) -> fab files
#   make enclosure   board geometry -> housing (STEP/STL) -> enclosure checks -> renders
#   make firmware    ESP32-C3 module firmware
#   make release     publish firmware and app as a GitHub release (needs the gh CLI)
#   make devkit      the same firmware for an ESP32 DEVKITV1 test bench
#   make android     Android app (debug APK)
#   make test        firmware core tests + Android unit tests
#   make all         pcb, enclosure, firmware, android

PY      ?= python3
ENC_PY  ?= enclosure/.venv/bin/python
# Local build settings (git-ignored), if there are any.
FW_ENV   = $(if $(wildcard firmware/.envrc),. ./.envrc &&,)

.PHONY: all pcb enclosure firmware release devkit android test

all: pcb enclosure firmware android

pcb:
	$(PY) pcb/schematic.py
	$(PY) pcb/check.py
	$(PY) pcb/board.py
	$(PY) pcb/fab.py

enclosure:
	$(PY) pcb/export_enclosure.py
	$(ENC_PY) enclosure/housing.py
	$(ENC_PY) enclosure/check.py
	$(ENC_PY) enclosure/render.py

firmware:
	cd firmware && $(FW_ENV) cargo build -p wink-app --release

release:
	scripts/release publish

devkit:
	firmware/scripts/devkit build

android:
	cd android && ./gradlew assembleDebug

test:
	cd firmware/wink-core && cargo test --target x86_64-unknown-linux-gnu
	cd android && ./gradlew testDebugUnitTest
