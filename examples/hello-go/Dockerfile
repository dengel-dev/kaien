FROM docker.io/library/golang:1.26.12-alpine3.25@sha256:4d2cf55d41880773be5cf6ad35fbdd53d3555d44e476a7892594482eac973bbe AS build
WORKDIR /src
COPY go.mod main.go ./
RUN CGO_ENABLED=0 GOPROXY=off GOTOOLCHAIN=local go build -trimpath -ldflags="-s -w" -o /hello-go .

FROM scratch
COPY --from=build /hello-go /hello-go
USER 65534:65534
ENV PORT=8080
EXPOSE 8080
ENTRYPOINT ["/hello-go"]
