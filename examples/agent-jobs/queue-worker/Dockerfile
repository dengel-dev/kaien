FROM docker.io/library/python:3.12.12-slim-bookworm@sha256:593bd06efe90efa80dc4eee3948be7c0fde4134606dd40d8dd8dbcade98e669c
ENV PYTHONDONTWRITEBYTECODE=1
RUN mkdir /work && chown 65534:65534 /work
COPY queue.py /app/queue.py
USER 65534:65534
CMD ["/usr/local/bin/python", "/app/queue.py", "consume"]
