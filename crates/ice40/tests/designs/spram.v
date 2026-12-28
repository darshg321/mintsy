// The four single-port RAMs with masks, standby and deselected cycles. An output counts only after a read.
module noise(input clk, output reg [63:0] r);
  initial r = 0;
  always @(posedge clk) r <= {r[62:0], ~(r[63] ^ r[62] ^ r[60] ^ r[59])} ^ {r[40:0], 23'd0} ^ 64'h9e3779b97f4a7c15;
endmodule

module top(input clk, input [1:0] ctl, output reg [15:0] o);
  wire [63:0] r;
  noise n(clk, r);
  // first every used address is written once in full
  reg [6:0] fill = 0;
  always @(posedge clk) if (!fill[6]) fill <= fill + 1;
  wire [63:0] q;
  reg [3:0] was_read = 0;
  genvar i;
  generate for (i = 0; i < 4; i = i + 1) begin : g
    wire [5:0] a = fill[6] ? r[5:0] ^ i : fill[5:0];
    wire write = !fill[6] || r[8 + i], select = !fill[6] || r[12 + i] || ctl[0];
    wire standby = fill[6] && r[40 + i] && ctl[1];
    SB_SPRAM256KA m(.ADDRESS({a[5:3], 8'h5a, a[2:0]}), .DATAIN(r[31:16] ^ {4{i[3:0]}}), .MASKWREN(fill[6] ? r[35:32] : 4'hf), .WREN(write),
      .CHIPSELECT(select), .CLOCK(clk), .STANDBY(standby), .SLEEP(1'b0), .POWEROFF(1'b1), .DATAOUT(q[16*i +: 16]));
    // after a write the output is undefined until the next read; in standby nothing is written or read
    always @(posedge clk) if (standby) was_read[i] <= 0; else if (select) was_read[i] <= !write;
  end endgenerate
  initial o = 0;
  always @(posedge clk) o <= {o[14:0], o[15]} ^ (was_read[0] ? q[15:0] : 0) ^ (was_read[1] ? q[31:16] : 0)
    ^ (was_read[2] ? q[47:32] : 0) ^ (was_read[3] ? q[63:48] : 0);
endmodule
