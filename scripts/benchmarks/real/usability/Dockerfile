FROM python:3.13-alpine@sha256:b47659d21a60135f52f162f9a9234784dcef99bdbaf6cd57c8486bfd0eddb29d
RUN apk add --no-cache postgresql-client
WORKDIR /app
COPY --chown=65534:65534 app.py revision commit ./
USER nobody
EXPOSE 80
CMD ["python", "-B", "app.py"]
