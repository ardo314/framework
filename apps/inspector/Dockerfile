FROM node:24-bookworm-slim AS build
WORKDIR /build
COPY sdks/typescript/package*.json sdks/typescript/
RUN npm ci --prefix sdks/typescript
COPY sdks/typescript/tsconfig.json sdks/typescript/
COPY sdks/typescript/src sdks/typescript/src
RUN npm run build --prefix sdks/typescript
COPY apps/inspector/package*.json apps/inspector/
RUN npm ci --prefix apps/inspector
COPY apps/inspector/tsconfig.json apps/inspector/
COPY apps/inspector/src apps/inspector/src
RUN npm run build --prefix apps/inspector

FROM node:24-bookworm-slim
WORKDIR /app
COPY --from=build /build/apps/inspector/dist ./dist
COPY --from=build /build/sdks/typescript/dist ./sdk
COPY apps/inspector/public ./public
COPY apps/inspector/server.mjs ./server.mjs
USER node
EXPOSE 8080
HEALTHCHECK --interval=5s --timeout=3s --start-period=5s --retries=12 \
    CMD node -e "fetch('http://127.0.0.1:8080/').then(r=>process.exit(r.ok?0:1)).catch(()=>process.exit(1))"
ENTRYPOINT ["node", "server.mjs"]
CMD ["--listen", "0.0.0.0:8080", "--sdk", "/app/sdk"]
