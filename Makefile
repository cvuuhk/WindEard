PREFIX ?= /usr/local
CARGO ?= cargo
DOCDIR ?= $(PREFIX)/share/doc/windEar

all:
	$(CARGO) build --release

test:
	$(CARGO) test

install: all
	install -Dm755 target/release/windEar $(DESTDIR)$(PREFIX)/bin/windEar
	install -Dm644 config/config.env.example $(DESTDIR)$(DOCDIR)/config.env.example
	install -Dm644 config/replacements.tsv.example $(DESTDIR)$(DOCDIR)/replacements.tsv.example
	install -Dm644 README.md $(DESTDIR)$(DOCDIR)/README.md

clean:
	$(CARGO) clean

.PHONY: all test install clean
