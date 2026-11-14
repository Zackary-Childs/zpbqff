TESTFLAGS = -- --nocapture

SHORT = 0

ifeq (${SHORT}, 0)
TESTFLAGS += --include-ignored
endif

# PSQS_NO_RESUB stops a broken test from resubmitting jobs forever, and
# --all-features is needed because the snapshots include Spectro's polyads
test:
	PSQS_NO_RESUB=1 RUST_BACKTRACE=1 cargo test --workspace --all-features ${TESTFLAGS} ${ARGS}

clean:
	cargo clean

clippy:
	cargo clippy --all-features --all-targets --workspace

cover:
	cargo tarpaulin --color=never --skip-clean ${TESTFLAGS} ${ARGS}

doc:
	cargo doc --no-deps ${ARGS}

TARGET =
ifeq (${DEBUG}, 1)
	TARGET += target/x86_64-unknown-linux-gnu/debug/pbqff
else
	TARGET += target/x86_64-unknown-linux-gnu/release/pbqff
endif

build:
ifeq (${DEBUG}, 1)
    # see https://msfjarvis.dev/posts/building-static-rust-binaries-for-linux
	RUSTFLAGS='-C target-feature=+crt-static' \
	cargo build --target x86_64-unknown-linux-gnu
else
    # see https://msfjarvis.dev/posts/building-static-rust-binaries-for-linux
	RUSTFLAGS='-C target-feature=+crt-static' \
	cargo build --release --target x86_64-unknown-linux-gnu
endif


# installs pbqff and the standalone spectro (built as spectro_bin) into
# ~/.cargo/bin. cargo builds them for the machine you run this on, so run it
# once per cluster OS
install:
	cargo install --locked --path crates/pbqff
	cargo install --locked --all-features --path crates/spectro_bin

src := $(shell find . -name '*.rs')

target/release/pbqff: $(src)
	cargo build --release

PREFIX := /usr/bin
MANDIR := /usr/local/share/man/man1
install.full: man/rpbqff.1 target/release/pbqff qffbuddy/qffbuddy.py
	sudo ln -sf $(realpath target/release/pbqff) $(PREFIX)/pbqff
	sudo ln -sf $(realpath qffbuddy/qffbuddy.py) $(PREFIX)/qffbuddy
	sudo cp $< $(MANDIR)/pbqff.1
	touch $@

ELAND_DEST = 'eland:programs/rust-pbqff/.'

# run `make woods-config` (or ./configure) once before the woods targets
woods-config:
	./configure

hash := $(shell git rev-parse HEAD | cut -c 1-7)

# optional: only needed for the woods/eland deployment targets below
-include .woods.mk
WOODS_DEST = ${WOODS}':bin/rpbqff'
ALPHA = .$(hash)

eland: build
	scp -C ${TARGET} ${ELAND_DEST}

woods: build docs
	scp -C ${TARGET} ${WOODS_DEST}

woods.alpha: build
	scp -C ${TARGET} ${WOODS_DEST}${ALPHA}

docs: man/rpbqff.1
	scp -C $? ${WOODS}':man/man1/.'
	date > docs

%.pdf: %.1
	groff -Tpdf $? -mman > $@

pbqff := crates/pbqff
man/config.man: $(pbqff)/src/config.rs scripts/config.awk
	scripts/config.awk $< > $@

man/rpbqff.1: man/rpbqff.head man/config.man man/example.man $(pbqff)/testfiles/test.toml man/rpbqff.tail
	cat $^ > $@

scripts: qffbuddy/qffbuddy*
	scp -C $? ${WOODS}':bin/'
	date > scripts
