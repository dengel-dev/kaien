ARG BASE
FROM ${BASE}
WORKDIR /app
ENV NEXT_TELEMETRY_DISABLED=1 NODE_ENV=production
COPY package.json package-lock.json ./
RUN npm ci --no-fund --no-audit
COPY pages ./pages
COPY server.mjs ./
RUN npm run build
ARG REVISION
ENV REVISION=${REVISION}
USER node
EXPOSE 80
CMD ["node","server.mjs"]
