## install

### linux / macos (reap)

```sh
reap install github.com/khimaros/hrns
```

### manual

download the archive for your platform from the assets below, verify checksums, and extract:

```sh
sha256sum -c SHA256SUMS --ignore-missing
tar -xzf hrns-<version>-<target>.tar.gz
```

## quick start

```sh
hrns --version
hrns --init
echo "explain quicksort in one sentence" | hrns
```
