.PHONY: build test srpm clean

build:
	cargo build --release --locked

test:
	cargo test --locked

srpm:
	./scripts/build-srpm.sh

clean:
	rm -rf target dist
