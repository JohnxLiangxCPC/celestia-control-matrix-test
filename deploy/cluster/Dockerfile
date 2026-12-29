FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
COPY service /usr/local/bin/service
USER 65534:65534
ENTRYPOINT ["/usr/local/bin/service", "serve"]
