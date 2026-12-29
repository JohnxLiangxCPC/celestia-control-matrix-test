FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
WORKDIR /srv
COPY gateway /usr/local/bin/gateway
COPY --chown=65534:65534 dashboard/ dashboard/
USER 65534:65534
ENTRYPOINT ["/usr/local/bin/gateway", "serve"]
