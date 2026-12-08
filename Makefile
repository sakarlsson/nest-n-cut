.PHONY: build install

build:
	cargo build --locked --release

install:
	bash scripts/install-user.sh
