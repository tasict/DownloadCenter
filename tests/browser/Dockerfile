# Chromium, Firefox and WebKit with all they need, and what drives them
FROM mcr.microsoft.com/playwright:v1.66.1-noble@sha256:6e51ecafc37cbc4a35e851b5610767561f89e7f0de7d2e91032b74a24f854199
WORKDIR /driver
RUN npm install --no-audit --no-fund --ignore-scripts playwright@1.66.1
ENV NODE_PATH=/driver/node_modules
WORKDIR /
