export const wsProp = {
  workspace: {
    type: 'string',
    description: '工作区绝对路径；缺省 = 这个会话自己的工作目录，再缺省 = 工作台最近打开的那个',
  },
};

export const timeSchema = {
  type: 'object',
  description: '时间区间（秒）：start 起始，duration > 0，可选 in >= 0、rate != 0',
  properties: {
    start: { type: 'number' },
    duration: { type: 'number', exclusiveMinimum: 0 },
    in: { type: 'number', minimum: 0 },
    rate: { type: 'number' },
  },
  required: ['start', 'duration'],
  additionalProperties: false,
};

export const transformSchema = {
  type: 'object',
  description: '二维变换：x, y, scaleX, scaleY, rotation（度）, opacity（0–1）',
  properties: {
    x: { type: 'number' },
    y: { type: 'number' },
    scaleX: { type: 'number' },
    scaleY: { type: 'number' },
    rotation: { type: 'number' },
    opacity: { type: 'number', minimum: 0, maximum: 1 },
  },
  additionalProperties: false,
};

export const patchCommandSchema = {
  anyOf: [
    {
      type: 'object',
      description: 'insert：新增图层或组',
      properties: {
        op: { type: 'string', enum: ['insert'] },
        layer: {
          type: 'object',
          properties: {
            id: { type: 'string' },
            name: { type: 'string' },
            time: timeSchema,
            hidden: { type: 'boolean' },
            transform: transformSchema,
            source: { type: 'string' },
            props: { type: 'object' },
            children: { type: 'array', items: { type: 'object' } },
          },
          required: ['id', 'name', 'time'],
          additionalProperties: false,
        },
        parent: { type: 'string' },
        index: { type: 'integer', minimum: 0 },
      },
      required: ['op', 'layer'],
      additionalProperties: false,
    },
    {
      type: 'object',
      description: 'remove：删除图层或组',
      properties: {
        op: { type: 'string', enum: ['remove'] },
        id: { type: 'string' },
      },
      required: ['op', 'id'],
      additionalProperties: false,
    },
    {
      type: 'object',
      description: 'move：调整图层/组所在父级或顺序',
      properties: {
        op: { type: 'string', enum: ['move'] },
        id: { type: 'string' },
        parent: { type: 'string' },
        index: { type: 'integer', minimum: 0 },
      },
      required: ['op', 'id'],
      additionalProperties: false,
    },
    {
      type: 'object',
      description:
        'update：修改图层属性或参数值（props）；公开参数定义请在 TSX 源码导出 export const exposedParams',
      properties: {
        op: { type: 'string', enum: ['update'] },
        id: { type: 'string' },
        patch: {
          type: 'object',
          description:
            '仅允许 name/time/hidden/transform/source/props；公开参数 schema 必须在 TSX 源码导出 export const exposedParams，不要传 propsSchema/params',
          properties: {
            name: { type: 'string' },
            time: timeSchema,
            hidden: { type: 'boolean' },
            transform: transformSchema,
            source: { type: 'string' },
            props: { type: 'object', description: '图层参数值（JSON 对象）' },
          },
          additionalProperties: false,
        },
      },
      required: ['op', 'id', 'patch'],
      additionalProperties: false,
    },
    {
      type: 'object',
      description: 'source：新增、更新或删除 sources 条目（传 null 删除）',
      properties: {
        op: { type: 'string', enum: ['source'] },
        id: { type: 'string' },
        value: {
          type: ['object', 'null'],
          properties: {
            kind: { type: 'string', enum: ['image', 'video', 'audio', 'composition', 'code'] },
            path: { type: 'string' },
            export: { type: 'string', description: 'kind=code 时必填导出符号名' },
          },
          required: ['kind', 'path'],
          additionalProperties: false,
        },
      },
      required: ['op', 'id', 'value'],
      additionalProperties: false,
    },
    {
      type: 'object',
      description: 'settings：修改合成画幅、帧率、时长或名称',
      properties: {
        op: { type: 'string', enum: ['settings'] },
        patch: {
          type: 'object',
          properties: {
            name: { type: 'string' },
            width: { type: 'integer', minimum: 1, maximum: 16384 },
            height: { type: 'integer', minimum: 1, maximum: 16384 },
            fps: { type: 'number', exclusiveMinimum: 0, maximum: 240 },
            duration: { type: 'number', exclusiveMinimum: 0, maximum: 86400 },
          },
          additionalProperties: false,
        },
      },
      required: ['op', 'patch'],
      additionalProperties: false,
    },
  ],
};
