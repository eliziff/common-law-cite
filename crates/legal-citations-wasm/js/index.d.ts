import type { ApiError } from "./bindings/ApiError";
export type { Citation } from "./bindings/Citation";
export type { Options } from "./bindings/Options";
export type { OffsetUnit } from "./bindings/OffsetUnit";
export type { NoteRange } from "./bindings/NoteRange";
export type { ExtractRequest } from "./bindings/ExtractRequest";
export type { ExtractResponse } from "./bindings/ExtractResponse";
export type { ResolveRequest } from "./bindings/ResolveRequest";
export type { ResolveResponse } from "./bindings/ResolveResponse";
export type { KeyForTextResponse } from "./bindings/KeyForTextResponse";
export type { FormatRequest } from "./bindings/FormatRequest";
export type { FormatResponse } from "./bindings/FormatResponse";
export type { UrlRequest } from "./bindings/UrlRequest";
export type { UrlResponse } from "./bindings/UrlResponse";
export type { AnnotateRequest } from "./bindings/AnnotateRequest";
export type { VersionResponse } from "./bindings/VersionResponse";
export type { SourcePart } from "./bindings/SourcePart";
export type { SourceSplit } from "./bindings/SourceSplit";
export type { SourceFields } from "./bindings/SourceFields";
export type { AliasTargetInfo } from "./bindings/AliasTargetInfo";
export type { ReferenceInfo } from "./bindings/ReferenceInfo";
export type { CitationCorrection } from "./bindings/CitationCorrection";
export type { CorrectedCitation } from "./bindings/CorrectedCitation";
export type { PinpointKind } from "./bindings/PinpointKind";
export type { Annotation } from "./bindings/Annotation";
export class LegalCitationsError extends Error { code: ApiError["code"]; }
export function init(input?: string | URL | Request | Response | BufferSource | WebAssembly.Module): Promise<void>;
export function initSync(module: BufferSource | WebAssembly.Module): void;
/** Any API method with its request object; returns its response object. */
export function call(method: string, request?: object): any;
/** Every API method by name: a string argument is the request's `text`; offsets are JavaScript string indices. */
export const api: Record<string, ((text: string, request?: object) => any) & ((request?: object) => any)>;
