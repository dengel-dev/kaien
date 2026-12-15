FROM python:3.13-alpine
WORKDIR /app
COPY --chown=65534:65534 app.py kaien-revision ./
USER 65534:65534
CMD ["python", "-IB", "app.py"]
