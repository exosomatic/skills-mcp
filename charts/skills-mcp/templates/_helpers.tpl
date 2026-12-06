{{/* Shared template helpers. */}}

{{- define "skills-mcp.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "skills-mcp.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{- define "skills-mcp.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "skills-mcp.selectorLabels" -}}
app.kubernetes.io/name: {{ include "skills-mcp.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{- define "skills-mcp.labels" -}}
helm.sh/chart: {{ include "skills-mcp.chart" . }}
{{ include "skills-mcp.selectorLabels" . }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{- define "skills-mcp.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "skills-mcp.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{- define "skills-mcp.image" -}}
{{- printf "%s:%s" .Values.image.repository (default .Chart.AppVersion .Values.image.tag) }}
{{- end }}

{{- define "skills-mcp.validate" -}}
{{- include "skills-mcp.validateS3" . }}
{{- include "skills-mcp.validateAuth" . }}
{{- if and .Values.postgresql.enabled .Values.database.existingSecret }}
{{- fail "set either postgresql.enabled (bundled Postgres) or database.existingSecret (external), not both" }}
{{- end }}
{{- if and (not .Values.postgresql.enabled) (not .Values.database.existingSecret) }}
{{- fail "set postgresql.enabled=true for the bundled Postgres, or database.existingSecret to name a Secret with the external connection URL" }}
{{- end }}
{{- end }}

{{/* Fails the render when the object storage settings are incomplete. */}}
{{- define "skills-mcp.validateS3" -}}
{{- if not (has .Values.content.backend (list "filesystem" "s3")) }}
{{- fail "content.backend must be filesystem or s3" }}
{{- end }}
{{- if and (eq .Values.content.backend "filesystem") (gt (int .Values.replicaCount) 1) (not .Values.content.filesystem.existingClaim) (eq .Values.content.filesystem.accessMode "ReadWriteOnce") }}
{{- fail "replicaCount above 1 with filesystem content needs a shared volume: set content.filesystem.accessMode to ReadWriteMany, or content.backend to s3" }}
{{- end }}
{{- if and (eq .Values.content.backend "s3") (not .Values.s3.bucket) }}
{{- fail "set s3.bucket to the bucket that holds skill file content, or content.backend to filesystem" }}
{{- end }}
{{- end }}

{{/* Fails the render when the sign-in settings are incomplete. */}}
{{- define "skills-mcp.validateAuth" -}}
{{- if and .Values.auth.oidc.audience (not .Values.auth.oidc.issuer) }}
{{- fail "auth.oidc.audience needs auth.oidc.issuer" }}
{{- end }}
{{- if and .Values.auth.oidc.issuer (not .Values.auth.oidc.audience) }}
{{- fail "auth.oidc.issuer needs auth.oidc.audience" }}
{{- end }}
{{- if .Values.auth.oidc.clientId }}
{{- if not .Values.auth.publicUrl }}
{{- fail "auth.oidc.clientId needs auth.publicUrl, the address users open" }}
{{- end }}
{{- if not .Values.auth.existingSecret }}
{{- fail "auth.oidc.clientId needs auth.existingSecret, a Secret that holds the encryption key" }}
{{- end }}
{{- end }}
{{- if and .Values.auth.clientSecretKey (not .Values.auth.existingSecret) }}
{{- fail "auth.clientSecretKey needs auth.existingSecret" }}
{{- end }}
{{- if and .Values.auth.publicUrl (not (hasPrefix "https://" .Values.auth.publicUrl)) (not (hasPrefix "http://" .Values.auth.publicUrl)) }}
{{- fail "auth.publicUrl must start with https:// or http://" }}
{{- end }}
{{- end }}

{{/* Name of the PersistentVolumeClaim that holds content with the filesystem backend. */}}
{{- define "skills-mcp.contentClaimName" -}}
{{- default (printf "%s-content" (include "skills-mcp.fullname" .) | trunc 63 | trimSuffix "-") .Values.content.filesystem.existingClaim }}
{{- end }}

{{- define "skills-mcp.postgresName" -}}
{{- printf "%s-postgresql" (include "skills-mcp.fullname" .) | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "skills-mcp.postgresSecretName" -}}
{{- default (include "skills-mcp.postgresName" .) .Values.postgresql.existingSecret }}
{{- end }}

{{/* Hooks: with bundled Postgres the database is a regular resource, which exists only after
     pre-install hooks run, so the migration waits for it as a post-install hook. The same holds
     when migrations.afterInstall is set, for a database created by the release's own sync. */}}
{{- define "skills-mcp.migrateHook" -}}
{{- if or .Values.postgresql.enabled .Values.migrations.afterInstall -}}
post-install,pre-upgrade
{{- else -}}
pre-install,pre-upgrade
{{- end -}}
{{- end }}

{{/* Environment variables shared by the API and migration containers. With bundled Postgres the
     password comes from a Secret, and DATABASE_URL refers to it with $(POSTGRES_PASSWORD), which
     Kubernetes expands from the earlier env entry. */}}
{{- define "skills-mcp.env" -}}
{{- if .Values.postgresql.enabled -}}
- name: POSTGRES_PASSWORD
  valueFrom:
    secretKeyRef:
      name: {{ include "skills-mcp.postgresSecretName" . | quote }}
      key: POSTGRES_PASSWORD
- name: DATABASE_URL
  value: {{ printf "postgres://%s:$(POSTGRES_PASSWORD)@%s:5432/%s" .Values.postgresql.username (include "skills-mcp.postgresName" .) .Values.postgresql.database | quote }}
{{- else -}}
- name: DATABASE_URL
  valueFrom:
    secretKeyRef:
      name: {{ .Values.database.existingSecret | quote }}
      key: {{ .Values.database.existingSecretKey | quote }}
{{- end }}
- name: DATABASE_POOL_SIZE
  value: {{ .Values.database.poolSize | quote }}
- name: DATABASE_POOL_TIMEOUT_SECS
  value: {{ .Values.database.poolTimeoutSeconds | quote }}
- name: CONTENT_BACKEND
  value: {{ .Values.content.backend | quote }}
{{- if eq .Values.content.backend "s3" }}
- name: S3_BUCKET
  value: {{ .Values.s3.bucket | quote }}
- name: S3_REQUEST_TIMEOUT_SECS
  value: {{ .Values.s3.requestTimeoutSeconds | quote }}
- name: S3_RETRIES
  value: {{ .Values.s3.retries | quote }}
- name: S3_REGION
  value: {{ .Values.s3.region | quote }}
{{- with .Values.s3.endpoint }}
- name: S3_ENDPOINT
  value: {{ . | quote }}
{{- end }}
{{- if .Values.s3.pathStyle }}
- name: S3_PATH_STYLE
  value: "true"
{{- end }}
{{- if .Values.s3.existingSecret }}
- name: AWS_ACCESS_KEY_ID
  valueFrom:
    secretKeyRef:
      name: {{ .Values.s3.existingSecret | quote }}
      key: {{ .Values.s3.accessKeyIdKey | quote }}
- name: AWS_SECRET_ACCESS_KEY
  valueFrom:
    secretKeyRef:
      name: {{ .Values.s3.existingSecret | quote }}
      key: {{ .Values.s3.secretAccessKeyKey | quote }}
{{- end }}
{{- else }}
- name: CONTENT_DIR
  value: {{ .Values.content.filesystem.mountPath | quote }}
{{- end }}
{{- if .Values.auth.publicUrl }}
- name: AUTH_PUBLIC_URL
  value: {{ .Values.auth.publicUrl | quote }}
{{- end }}
- name: AUTH_SESSION_TTL_SECS
  value: {{ .Values.auth.sessionTtlSeconds | quote }}
{{- if .Values.auth.oidc.issuer }}
- name: AUTH_OIDC_ISSUER
  value: {{ .Values.auth.oidc.issuer | quote }}
- name: AUTH_OIDC_AUDIENCE
  value: {{ .Values.auth.oidc.audience | quote }}
- name: AUTH_OIDC_SCOPE_CLAIM
  value: {{ .Values.auth.oidc.scopeClaim | quote }}
- name: AUTH_OIDC_READ_SCOPE
  value: {{ .Values.auth.oidc.readScope | quote }}
- name: AUTH_OIDC_WRITE_SCOPE
  value: {{ .Values.auth.oidc.writeScope | quote }}
{{- with .Values.auth.oidc.jwksUrl }}
- name: AUTH_OIDC_JWKS_URL
  value: {{ . | quote }}
{{- end }}
{{- end }}
{{- with .Values.auth.oidc.clientId }}
- name: AUTH_OIDC_CLIENT_ID
  value: {{ . | quote }}
{{- end }}
{{- if and .Values.auth.existingSecret .Values.auth.oidc.clientId }}
- name: AUTH_ENCRYPTION_KEY
  valueFrom:
    secretKeyRef:
      name: {{ .Values.auth.existingSecret | quote }}
      key: {{ .Values.auth.encryptionKeyKey | quote }}
{{- end }}
{{- if and .Values.auth.existingSecret .Values.auth.clientSecretKey }}
- name: AUTH_OIDC_CLIENT_SECRET
  valueFrom:
    secretKeyRef:
      name: {{ .Values.auth.existingSecret | quote }}
      key: {{ .Values.auth.clientSecretKey | quote }}
{{- end }}
{{- with .Values.allowedHosts }}
- name: MCP_ALLOWED_HOSTS
  value: {{ join "," . | quote }}
{{- end }}
{{- end }}

{{/* Container securityContext and pod-level settings are rendered inline by each template. */}}
