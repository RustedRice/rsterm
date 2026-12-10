# rsterm - simple terminal
# See LICENSE file for copyright and license details.
.POSIX:

PREFIX = /usr/local
MANPREFIX = $(PREFIX)/share/man
# Where tic writes st.info. Empty means tic's own choice: the system
# database as root, ~/.terminfo otherwise. Required with DESTDIR.
TERMINFODIR =
CARGO = cargo

all:
	$(CARGO) build --release --locked

test:
	$(CARGO) test --locked

clean:
	$(CARGO) clean

# Doesn't build, so `sudo make install` never runs cargo as root.
install:
	test -x target/release/rsterm || { echo 'run make first' >&2; exit 1; }
	test -z "$(DESTDIR)" || test -n "$(TERMINFODIR)" || \
		{ echo 'DESTDIR needs TERMINFODIR too, e.g. TERMINFODIR=/usr/share/terminfo' >&2; exit 1; }
	mkdir -p $(DESTDIR)$(PREFIX)/bin
	cp -f target/release/rsterm $(DESTDIR)$(PREFIX)/bin
	chmod 755 $(DESTDIR)$(PREFIX)/bin/rsterm
	mkdir -p $(DESTDIR)$(MANPREFIX)/man1
	v=$$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml); \
		sed "s/VERSION/$$v/g; s|PREFIX|$(PREFIX)|g" < rsterm.1 > $(DESTDIR)$(MANPREFIX)/man1/rsterm.1
	chmod 644 $(DESTDIR)$(MANPREFIX)/man1/rsterm.1
	mkdir -p $(DESTDIR)$(PREFIX)/share/rsterm
	cp -f rsterm.toml $(DESTDIR)$(PREFIX)/share/rsterm/rsterm.toml
	chmod 644 $(DESTDIR)$(PREFIX)/share/rsterm/rsterm.toml
	if [ -n "$(TERMINFODIR)" ]; then \
		mkdir -p "$(DESTDIR)$(TERMINFODIR)" && tic -sx -o "$(DESTDIR)$(TERMINFODIR)" st.info; \
	else \
		tic -sx st.info; \
	fi

# Leaves the terminfo entries alone: they're st's, and st may use them too.
uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/rsterm\
		$(DESTDIR)$(MANPREFIX)/man1/rsterm.1\
		$(DESTDIR)$(PREFIX)/share/rsterm/rsterm.toml
	rmdir $(DESTDIR)$(PREFIX)/share/rsterm 2>/dev/null || true

.PHONY: all test clean install uninstall
