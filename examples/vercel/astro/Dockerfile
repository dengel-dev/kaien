FROM node:24.15.0-alpine AS build
WORKDIR /app
ENV ASTRO_TELEMETRY_DISABLED=1
COPY package.json ./
RUN npm install --ignore-scripts --no-audit --no-fund
COPY . .
RUN npm run build

FROM python:3.13-alpine
WORKDIR /app
COPY --from=build /app/dist .
USER 65534:65534
EXPOSE 8080
CMD ["python","-IB","-m","http.server","8080","--bind","0.0.0.0"]
