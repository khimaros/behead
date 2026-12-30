## install

### linux (reap)

```sh
reap install github.com/khimaros/behead
```

### manual

download the archive for your architecture from the assets below, verify checksums, and extract:

```sh
sha256sum -c SHA256SUMS --ignore-missing
tar -xzf behead-<version>-<target>.tar.gz
```

## quick start

```sh
behead --version
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj /O=behead-dev -keyout phone.key -out phone.crt
behead --cert phone.crt --key phone.key --listen 127.0.0.1:5277 \
  --video-cmd 'ffmpeg -f lavfi -i testsrc2=size={width}x{height}:rate={fps},realtime -pix_fmt yuv420p -c:v libx264 -preset ultrafast -tune zerolatency -profile:v baseline -g {fps} -f h264 -'
```
