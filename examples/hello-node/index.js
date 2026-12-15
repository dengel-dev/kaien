const http = require("node:http");
http.createServer((request, response) => {
  response.writeHead(200, {"Content-Type": "text/plain"});
  response.end("kaien-node-ready\n");
}).listen(Number(process.env.PORT || 8080), "0.0.0.0");
