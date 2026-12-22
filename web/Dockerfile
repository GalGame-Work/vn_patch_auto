# SPDX-License-Identifier: MPL-2.0
# License terms: https://www.mozilla.org/MPL/2.0/

# ---- 构建阶段 ----
FROM node:22-alpine AS build
WORKDIR /app

COPY package.json package-lock.json vite.config.ts tsconfig.json ./
COPY src/app.html ./src/app.html
RUN npm ci

COPY . .
ARG VITE_API_BASE=
ENV VITE_API_BASE=$VITE_API_BASE
RUN npm run build

# ---- 运行阶段 ----
FROM node:22-alpine AS runtime
WORKDIR /app
ENV NODE_ENV=production
ENV PORT=3000
ENV HOST=0.0.0.0

COPY --from=build /app/build ./build
COPY --from=build /app/node_modules ./node_modules
COPY --from=build /app/package.json ./package.json

EXPOSE 3000
CMD ["node", "build"]
