FROM docker.io/library/python:3.12.12-slim-bookworm@sha256:593bd06efe90efa80dc4eee3948be7c0fde4134606dd40d8dd8dbcade98e669c
ENV PYTHONDONTWRITEBYTECODE=1 LANGSMITH_TRACING=false LANGCHAIN_TRACING_V2=false
WORKDIR /app
COPY pyproject.toml uv.lock ./
# Exported requirements are checked in and generated from uv.lock.
COPY requirements.txt ./
RUN pip install --no-cache-dir --require-hashes -r requirements.txt
COPY main.py ./
USER 65534:65534
CMD ["/usr/local/bin/python", "/app/main.py", "{\"text\":\"Login ERROR\"}"]
