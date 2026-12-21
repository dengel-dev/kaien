FROM docker.io/library/python:3.12.12-slim-bookworm@sha256:593bd06efe90efa80dc4eee3948be7c0fde4134606dd40d8dd8dbcade98e669c
ENV PYTHONDONTWRITEBYTECODE=1
WORKDIR /app
COPY --chown=65534:65534 main.py ./
USER 65534:65534
CMD ["/usr/local/bin/python", "/app/main.py", "{\"runs\":[{\"id\":\"run-1\",\"status\":\"succeeded\"},{\"id\":\"run-2\",\"status\":\"failed\"},{\"id\":\"run-3\",\"status\":\"pending\"}]}"]
