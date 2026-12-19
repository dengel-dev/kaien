FROM node:24.15.0-alpine
WORKDIR /app
ENV NEXT_TELEMETRY_DISABLED=1 NUXT_TELEMETRY_DISABLED=1
COPY package.json ./
RUN npm install --ignore-scripts --no-audit --no-fund
COPY . .
RUN npm run build
ENV NODE_ENV=production HOST=0.0.0.0
USER 65534:65534
EXPOSE 8080
CMD ["node","node_modules/next/dist/bin/next","start","--hostname","0.0.0.0"]
