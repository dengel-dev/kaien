FROM python:3.13-alpine
WORKDIR /app
COPY --chown=65534:65534 site/ ./
COPY --chown=65534:65534 kaien-revision ./revision.txt
USER 65534:65534
EXPOSE 8080
CMD ["python", "-IB", "-m", "http.server", "8080", "--bind", "0.0.0.0"]
