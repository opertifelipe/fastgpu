CARGO ?= cargo
IMAGE ?= felipeoperti/fastgpu-workspace:latest

.PHONY: build test image test-image install npm-package test-npm
build:
	RUSTFLAGS="$(RUSTFLAGS) --remap-path-prefix=$(HOME)=/build --remap-path-prefix=$(CURDIR)=/fastgpu" $(CARGO) build --release --locked --target-dir target
	mkdir -p bin
	cp target/release/fastgpu bin/fastgpu
test:
	$(CARGO) fmt --all -- --check
	$(CARGO) test --locked
	$(CARGO) clippy --locked --all-targets -- -D warnings
image:
	docker build --build-arg BUILDKIT_INLINE_CACHE=1 -f docker/Dockerfile -t $(IMAGE) .
test-image:
	bash tests/image.sh "$(IMAGE)"
install: build
	install -D -m 755 bin/fastgpu $(DESTDIR)$(HOME)/.local/bin/fastgpu
npm-package:
	mkdir -p dist
	npm pack --pack-destination dist
test-npm:
	npm test
